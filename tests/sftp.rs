//! M5: SFTP verification without an external sshd (in-process russh server).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neoterm::sftp::{Op, Sftp, Xfer};
use neoterm::ssh::{Auth, Endpoint, HostKeys, SshConfig};
use russh::server::{self, Auth as ServerAuth, Msg, Server as _, Session as ServerSession};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File as SftpFile, FileAttributes, Handle, Name, OpenFlags, SftpHandle,
    SftpString, Status, StatusCode,
};

const HOST_KEY: &str = include_str!("keys/test_host_ed25519");

/// Server state: channel per id (for clients) + SFTP file/dir handles.
#[derive(Default)]
struct Store {
    channels: Mutex<HashMap<ChannelId, Channel<Msg>>>,
    dirs: Mutex<HashMap<Vec<u8>, Vec<SftpFile>>>,
    files: Mutex<HashMap<Vec<u8>, std::fs::File>>,
}

struct Handler {
    store: Arc<Store>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _user: &str, password: &str) -> Result<ServerAuth, Self::Error> {
        Ok(if password == "secret" { ServerAuth::Accept } else { ServerAuth::reject() })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.store.channels.lock().unwrap().insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        let channel = self.store.channels.lock().unwrap().remove(&channel_id);
        session.channel_success(channel_id)?;
        if let Some(channel) = channel {
            let store = Arc::clone(&self.store);
            // Must be spawned: waiting here would block the SSH transport loop.
            tokio::spawn(async move {
                russh_sftp::server::run(channel.into_stream(), Fs { store }).await;
            });
        }
        Ok(())
    }
}

/// SFTP handler rooted at a temp dir; absolute paths map into that root.
struct Fs {
    store: Arc<Store>,
}

/// The SFTP server filesystem root used by every test in this file.
fn root_dir() -> PathBuf {
    static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut guard = ROOT.lock().unwrap();
    guard
        .get_or_insert_with(|| {
            let dir = std::env::temp_dir().join(format!("neoterm-sftp-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .clone()
}

/// SFTP path -> local path; used by every method below.
fn local(path: &SftpString) -> PathBuf {
    let text = path.to_string();
    root_dir().join(text.trim_start_matches('/'))
}

impl russh_sftp::server::Handler for Fs {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let name = path.to_string();
        let name = if name.contains('/') { name } else { String::new() };
        Ok(Name { id, files: vec![SftpFile::dummy(name)] })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let read = std::fs::read_dir(local(&path)).map_err(|_| StatusCode::NoSuchFile)?;
        let mut files = Vec::new();
        for entry in read.flatten() {
            let metadata = entry.metadata().map_err(|_| StatusCode::Failure)?;
            let attrs = FileAttributes::from(&metadata);
            files.push(SftpFile::new(entry.file_name().to_string_lossy().to_string(), attrs));
        }
        self.store.dirs.lock().unwrap().insert(path.as_bytes().to_vec(), files);
        Ok(Handle { id, handle: SftpHandle::from(path.into_bytes()) })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.store.dirs.lock().unwrap().remove(handle.as_bytes()) {
            Some(files) => Ok(Name { id, files }),
            None => Err(StatusCode::Eof),
        }
    }

    async fn close(&mut self, id: u32, _handle: SftpHandle) -> Result<Status, Self::Error> {
        Ok(ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = local(&filename);
        let file = if pflags.contains(OpenFlags::WRITE) {
            if !pflags.contains(OpenFlags::CREATE) {
                std::fs::OpenOptions::new().write(true).open(&path)
            } else if pflags.contains(OpenFlags::TRUNCATE) {
                std::fs::File::create(&path)
            } else {
                std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)
            }
        } else {
            std::fs::File::open(&path)
        };
        let file = file.map_err(|_| StatusCode::NoSuchFile)?;
        self.store.files.lock().unwrap().insert(filename.as_bytes().to_vec(), file);
        Ok(Handle { id, handle: SftpHandle::from(filename.into_bytes()) })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let file = {
            let mut files = self.store.files.lock().unwrap();
            let file = files.get_mut(&handle.as_bytes().to_vec()).ok_or(StatusCode::Failure)?;
            file.seek(SeekFrom::Start(offset)).map_err(|_| StatusCode::Failure)?;
            let mut buffer = vec![0u8; len as usize];
            let read = file.read(&mut buffer).map_err(|_| StatusCode::Failure)?;
            buffer.truncate(read);
            buffer
        };
        Ok(Data { id, data: file })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut files = self.store.files.lock().unwrap();
        let file = files.get_mut(handle.as_bytes()).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| StatusCode::Failure)?;
        file.write_all(&data).map_err(|_| StatusCode::Failure)?;
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let metadata = std::fs::metadata(local(&path)).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Attrs { id, attrs: FileAttributes::from(&metadata) })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let Some(mode) = attrs.permissions else {
            return Err(StatusCode::OpUnsupported);
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(local(&path), std::fs::Permissions::from_mode(mode & 0o7777))
                .map_err(|_| StatusCode::NoSuchFile)?;
            return Ok(ok(id));
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(StatusCode::OpUnsupported)
        }
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        std::fs::remove_file(local(&filename)).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        std::fs::create_dir(local(&path)).map_err(|_| StatusCode::Failure)?;
        Ok(ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        std::fs::rename(local(&oldpath), local(&newpath)).map_err(|_| StatusCode::Failure)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        // `remove_dir` refuses a non-empty folder, exactly like the real server.
        std::fs::remove_dir(local(&path)).map_err(|_| StatusCode::Failure)?;
        Ok(ok(id))
    }
}

/// A success `Status` with the standard message.
fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".to_owned(), language_tag: "en-US".to_owned() }
}

/// Run the server in-process on an ephemeral port; return its endpoint.
fn start_server() -> (Endpoint, ServerGuard) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime.block_on(async {
        tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
    });
    let port = listener.local_addr().unwrap().port();

    let key = russh::keys::decode_secret_key(HOST_KEY, None).unwrap();
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        ..server::Config::default()
    });
    let mut server = TestServer { store: Arc::new(Store::default()) };
    runtime.spawn(async move {
        let running = server.run_on_socket(config, &listener);
        let _ = running.await;
    });

    let endpoint = Endpoint {
        host: "127.0.0.1".to_owned(),
        port,
        user: "tester".to_owned(),
        auth: Auth::Password("secret".to_owned()),
    };
    (endpoint, ServerGuard(Some(runtime)))
}

/// A minimal `russh::server::Server`: one handler per connection.
struct TestServer {
    store: Arc<Store>,
}

impl server::Server for TestServer {
    type Handler = Handler;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Handler {
        Handler { store: Arc::clone(&self.store) }
    }
}

/// Shuts the server runtime down when the test ends.
struct ServerGuard(Option<tokio::runtime::Runtime>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_timeout(Duration::from_millis(200));
        }
    }
}

fn config() -> SshConfig {
    SshConfig { host_keys: HostKeys::AcceptAny, ..SshConfig::default() }
}

#[test]
fn sftp_upload_list_download_and_remove() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    let seed = root_dir().join("payload.txt");
    std::fs::write(&seed, b"hello sftp").unwrap();
    std::fs::create_dir_all(root_dir().join("sub")).unwrap();

    // list: folders first, then files; mode and size read back.
    let entries = client.list("/").unwrap();
    assert!(entries[0].dir, "folder harus di depan: {entries:?}");
    assert!(entries.iter().any(|e| e.name == "payload.txt" && e.size == 10));

    // upload -> download -> compare bytes.
    let queue = vec![
        Xfer { op: Op::Upload, local: seed.clone(), remote: "/round-trip.txt".to_owned() },
        Xfer { op: Op::Download, local: root_dir().join("copy.txt"), remote: "/round-trip.txt".to_owned() },
    ];
    let results = neoterm::sftp::run_queue(&client, &queue);
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(std::fs::read(root_dir().join("copy.txt")).unwrap(), b"hello sftp");

    // stat + remove.
    assert_eq!(client.stat("/copy.txt").unwrap().size, Some(10));
    client.remove("/copy.txt").unwrap();
    assert!(client.stat("/copy.txt").is_err());
}

#[test]
fn sftp_mkdir_rename_and_rmdir() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    // New folder + rename it (used by the Remote pane's ＋ and right-click menu).
    client.create_dir("/photos").unwrap();
    assert!(client.stat("/photos").unwrap().is_dir());
    client.rename("/photos", "/photos-2026").unwrap();
    assert!(client.stat("/photos-2026").unwrap().is_dir());
    assert!(client.stat("/photos").is_err(), "nama lama harus hilang");

    // A file keeps its bytes across a rename.
    std::fs::write(root_dir().join("dump.txt"), b"abcd").unwrap();
    client.rename("/dump.txt", "/dump-old.txt").unwrap();
    assert_eq!(client.stat("/dump-old.txt").unwrap().size, Some(4));

    // rmdir only takes an empty folder; the file case still goes through `remove`.
    client.remove_dir("/photos-2026").unwrap();
    assert!(client.stat("/photos-2026").is_err());
    assert!(client.create_dir("/full").is_ok());
    std::fs::write(root_dir().join("full/keep.txt"), b"x").unwrap();
    assert!(client.remove_dir("/full").is_err(), "folder tidak kosong = gagal");

    // Cleanup so the shared temp root stays as the other tests expect it.
    client.remove("/dump-old.txt").unwrap();
    client.remove("/full/keep.txt").unwrap();
    client.remove_dir("/full").unwrap();
}

#[test]
fn sftp_reports_wrong_password_as_error() {
    let (mut endpoint, _guard) = start_server();
    endpoint.auth = Auth::Password("salah".to_owned());
    assert!(Sftp::connect(&endpoint, &config()).is_err());
}

#[test]
fn a_partial_download_resumes_where_it_stopped() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    let payload: Vec<u8> = (0..500u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(root_dir().join("resume.bin"), &payload).unwrap();

    // A 200-byte local file with the same head: only the tail should come over.
    let local = root_dir().join("resume-local.bin");
    std::fs::write(&local, &payload[..200]).unwrap();
    let state = neoterm::sftp::JobState::default();
    let report = client.download_into("/resume.bin", &local, Some(&state)).unwrap();
    assert_eq!(report.bytes, 300, "hanya sisa file yang diunduh");
    assert_eq!(state.bytes(), 500, "progress menghitung dari 0");
    assert_eq!(state.total(), 500);
    assert_eq!(std::fs::read(&local).unwrap(), payload);
}

#[test]
fn a_partial_upload_resumes_where_it_stopped() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    let payload: Vec<u8> = (0..400u32).map(|n| (n * 7 % 251) as u8).collect();
    let local = root_dir().join("up-local.bin");
    std::fs::write(&local, &payload).unwrap();

    // A remote half that is a prefix of the local file: only the tail is sent.
    std::fs::write(root_dir().join("up-remote.bin"), &payload[..150]).unwrap();
    let state = neoterm::sftp::JobState::default();
    let resumed = client.upload_from(&local, "/up-remote.bin", Some(&state)).unwrap();
    assert_eq!(resumed.bytes, 250, "resume mengirim sisa saja");
    assert_eq!(state.bytes(), 400);
    assert_eq!(state.total(), 400);
    assert_eq!(std::fs::read(root_dir().join("up-remote.bin")).unwrap(), payload);

    // A remote longer than the local file starts over instead of appending.
    std::fs::write(root_dir().join("up-remote.bin"), vec![9u8; 1000]).unwrap();
    let restarted = client.upload(&local, "/up-remote.bin").unwrap();
    assert_eq!(restarted.bytes, 400, "file lebih panjang = tulis ulang");
    assert_eq!(std::fs::read(root_dir().join("up-remote.bin")).unwrap(), payload);

    let _ = std::fs::remove_file(root_dir().join("up-remote.bin"));
    let _ = std::fs::remove_file(root_dir().join("up-local.bin"));
}

#[test]
fn a_folder_download_walks_the_tree() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    std::fs::create_dir_all(root_dir().join("tree/sub")).unwrap();
    std::fs::write(root_dir().join("tree/a.txt"), b"aa").unwrap();
    std::fs::write(root_dir().join("tree/sub/b.txt"), b"bbb").unwrap();

    let local = root_dir().join("tree-copy");
    let report = client.download_tree("/tree", &local, None).unwrap();
    assert_eq!(report.bytes, 5);
    assert_eq!(std::fs::read(local.join("a.txt")).unwrap(), b"aa");
    assert_eq!(std::fs::read(local.join("sub/b.txt")).unwrap(), b"bbb");

    // The same walk uploads the copy into a fresh remote folder.
    let (second, _guard) = start_server();
    let other = Sftp::connect(&second, &config()).unwrap();
    other.upload_tree(&local, "/incoming", None).unwrap();
    assert_eq!(std::fs::read(root_dir().join("incoming/sub/b.txt")).unwrap(), b"bbb");

    // Cleanup, so the shared temp root stays as the other tests expect it.
    let _ = std::fs::remove_dir_all(root_dir().join("tree"));
    let _ = std::fs::remove_dir_all(&local);
    let _ = std::fs::remove_dir_all(root_dir().join("incoming"));
}

#[cfg(unix)]
#[test]
fn chmod_sets_the_bits_the_listing_reports() {
    let (endpoint, _guard) = start_server();
    let client = Sftp::connect(&endpoint, &config()).unwrap();

    std::fs::write(root_dir().join("mode.txt"), b"x").unwrap();
    client.set_mode("/mode.txt", 0o600).unwrap();
    let entry = client
        .list("/")
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "mode.txt")
        .unwrap();
    assert_eq!(entry.mode, 0o600);
    // Round trip through the string the dialog shows.
    assert_eq!(neoterm::sftp::parse_mode(&neoterm::sftp::mode_string(entry.mode)), Some(0o600));

    client.remove("/mode.txt").unwrap();
}

