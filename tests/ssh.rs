//! M2: SSH path verification without an external sshd (in-process russh server).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use neoterm::session::Session;
use neoterm::ssh::{Auth, Endpoint, HostKeys, SshConfig, SshSession};
use russh::server::{self, Auth as ServerAuth, Msg, Server as _, Session as ServerSession};
use russh::{Channel, ChannelId, Pty};
use std::sync::atomic::{AtomicBool, Ordering};

const HOST_KEY: &str = include_str!("keys/test_host_ed25519");

/// Local tests must not touch `~/.ssh/known_hosts` (that is tested separately).
fn test_config() -> SshConfig {
    SshConfig {
        host_keys: HostKeys::AcceptAny,
        ..SshConfig::default()
    }
}

#[derive(Default)]
struct Store {
    /// port -> destination address; mimics `direct-tcpip` for the first hop.
    forward: Mutex<HashMap<u32, String>>,
    shell_output: Mutex<String>,
    exec_output: Mutex<String>,
    /// Set when the client asked for `auth-agent-req@openssh.com`.
    agent_forward_requested: AtomicBool,
}

impl Store {
    fn forwarded(&self, port: u32) -> Option<String> {
        self.forward.lock().unwrap().get(&port).cloned()
    }

    fn set_forward(&self, port: u32, upstream: String) {
        self.forward.lock().unwrap().insert(port, upstream);
    }
}

struct Handler {
    rows: usize,
    store: Arc<Store>,
    shells: HashSet<ChannelId>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _user: &str,
        password: &str,
    ) -> Result<ServerAuth, Self::Error> {
        Ok(if password == "secret" {
            ServerAuth::Accept
        } else {
            ServerAuth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: server::VerifiedPublicKey<'_>,
    ) -> Result<ServerAuth, Self::Error> {
        Ok(ServerAuth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.shells.insert(channel.id());
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        _host: &str,
        port: u32,
        _origin: &str,
        _origin_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        let Some(upstream) = self.store.forwarded(port) else {
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            if let Ok(mut tcp) = tokio::net::TcpStream::connect(&upstream).await {
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
            }
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _cols: u32,
        rows: u32,
        _pix_w: u32,
        _pix_h: u32,
        _modes: &[(Pty, u32)],
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.rows = rows as usize;
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, "ready\r\n")?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).to_string();
        *self.store.exec_output.lock().unwrap() = command.clone();
        session.channel_success(channel)?;
        session.data(channel, format!("ran={command}\r\n"))?;
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        let echo = format!("rows={} got={}", self.rows, String::from_utf8_lossy(data));
        *self.store.shell_output.lock().unwrap() = echo.clone();
        if self.shells.contains(&channel) {
            session.data(channel, format!("{echo}\r\n"))?;
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        _cols: u32,
        rows: u32,
        _pix_w: u32,
        _pix_h: u32,
        session: &mut ServerSession,
    ) -> Result<(), Self::Error> {
        self.rows = rows as usize;
        session.channel_success(channel)?;
        Ok(())
    }

    /// The client asked for agent forwarding: succeed and remember it.
    async fn agent_request(
        &mut self,
        _channel: ChannelId,
        _session: &mut ServerSession,
    ) -> Result<bool, Self::Error> {
        self.store
            .agent_forward_requested
            .store(true, Ordering::Relaxed);
        Ok(true)
    }
}

struct TestServer {
    store: Arc<Store>,
}

impl server::Server for TestServer {
    type Handler = Handler;

    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Handler {
        Handler {
            rows: 0,
            store: Arc::clone(&self.store),
            shells: HashSet::new(),
        }
    }

    fn handle_session_error(&mut self, error: <Handler as server::Handler>::Error) {
        eprintln!("server session error: {error:?}");
    }
}

struct ServerGuard(Option<tokio::runtime::Runtime>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_timeout(std::time::Duration::from_millis(200));
        }
    }
}

/// Bind an ephemeral port + run the server on its own runtime.
fn start_server() -> (u16, Arc<Store>, ServerGuard) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let store = Arc::new(Store::default());
    let listener = runtime.block_on(async {
        tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap()
    });
    let port = listener.local_addr().unwrap().port();

    let key = russh::keys::decode_secret_key(HOST_KEY, None).unwrap();
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: std::time::Duration::from_millis(10),
        auth_rejection_time_initial: Some(std::time::Duration::from_millis(0)),
        ..server::Config::default()
    });
    let mut server = TestServer {
        store: Arc::clone(&store),
    };
    runtime.spawn(async move {
        let running = server.run_on_socket(config, &listener);
        let _ = running.await;
    });
    (port, store, ServerGuard(Some(runtime)))
}

fn read_screen(session: &SshSession) -> String {
    let screen = session.screen();
    let screen = screen.lock().unwrap();
    (0..screen.screen_lines())
        .map(|row| screen.row_text(row))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Wait until the screen contains `needle`, at most 5 seconds.
fn wait_for(session: &mut SshSession, needle: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let text = read_screen(session);
        if text.contains(needle) {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "menunggu {needle:?}, layar:\n{text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn host_key_is_recorded_and_change_is_rejected() {
    let (port, _, _guard) = start_server();
    let dir = std::env::temp_dir().join(format!("neoterm-known-hosts-{port}"));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("known_hosts");
    let _ = std::fs::remove_file(&path);
    let config = SshConfig {
        host_keys: HostKeys::KnownHosts(path.clone()),
        ..SshConfig::default()
    };
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };

    SshSession::connect(&[], &endpoint, 80, 24, &config).unwrap();
    let recorded = std::fs::read_to_string(&path).unwrap();
    assert!(
        recorded.contains(&format!("[127.0.0.1]:{port} ssh-ed25519")),
        "{recorded}"
    );

    // Known host with a different key -> reject (man-in-the-middle).
    let impostor = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys/test_user_ed25519.pub"),
    )
    .unwrap();
    let impostor: Vec<&str> = impostor.split_whitespace().take(2).collect();
    std::fs::write(
        &path,
        format!("[127.0.0.1]:{port} {}\n", impostor.join(" ")),
    )
    .unwrap();
    let error = match SshSession::connect(&[], &endpoint, 80, 24, &config) {
        Ok(_) => panic!("key berubah harus ditolak"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("server key changed"), "{error}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn password_shell_roundtrip() {
    let (port, store, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));

    session.write(b"ping").unwrap();
    let text = wait_for(&mut session, "got=ping");
    assert!(text.contains("got=ping"), "{text}");

    // The resize must reach the server and show up in the next echo.
    session.resize(100, 40).unwrap();
    session.write(b"again").unwrap();
    let text = wait_for(&mut session, "rows=40");
    assert!(text.contains("rows=40"), "{text}");
    assert_eq!(
        store.shell_output.lock().unwrap().as_str(),
        "rows=40 got=again"
    );
}

/// The GUI must unseal a `{cipher}` password marker before connecting.
#[test]
fn sealed_password_unseals_before_connecting() {
    use neoterm::session::store::{Profile, StoredSession};

    let (port, _, _guard) = start_server();
    let root = std::env::temp_dir().join(format!("neoterm-profile-{}", free_port()));
    let profile = Profile {
        name: "default".to_owned(),
        root: root.clone(),
    };
    let mut sessions = vec![StoredSession {
        uuid: "sealed-1".to_owned(),
        label: "test".to_owned(),
        protocol: "ssh".to_owned(),
        target: "127.0.0.1".to_owned(),
        port,
        user: "tester".to_owned(),
        password: "secret".to_owned(),
        ..StoredSession::default()
    }];
    profile.seal_secrets(&mut sessions, "master").unwrap();
    profile.save_sessions(&sessions).unwrap();

    let endpoint = |password: String| Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password(password),
    };

    // The JSON holds a `{cipher}...` marker, not the password.
    let mut loaded = profile.load_sessions().unwrap();
    assert!(
        loaded[0].password.starts_with("{cipher}"),
        "{}",
        loaded[0].password
    );
    // Sending the marker as the password is rejected.
    let error = SshSession::connect(
        &[],
        &endpoint(loaded[0].password.clone()),
        80,
        24,
        &test_config(),
    )
    .err()
    .expect("marker bocor harus gagal auth");
    assert!(error.to_string().contains("auth gagal"), "{error}");

    // Unsealing restores the real password and the connection succeeds.
    profile.unseal_secrets(&mut loaded, "master");
    SshSession::connect(
        &[],
        &endpoint(loaded[0].password.clone()),
        80,
        24,
        &test_config(),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn password_auth_failure_is_an_error() {
    let (port, _, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("salah".into()),
    };
    let error = match SshSession::connect(&[], &endpoint, 80, 24, &test_config()) {
        Ok(_) => panic!("auth harus gagal"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("auth gagal"), "{error}");
}

#[test]
fn publickey_file_authenticates() {
    let (port, _, _guard) = start_server();
    let key = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys/test_user_ed25519");
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::KeyFile {
            path: key.display().to_string(),
            passphrase: None,
        },
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
}

#[test]
fn pointing_at_the_public_key_is_reported_before_auth() {
    let (port, _, _guard) = start_server();
    let key =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys/test_user_ed25519.pub");
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::KeyFile {
            path: key.display().to_string(),
            passphrase: None,
        },
    };
    let error = match SshSession::connect(&[], &endpoint, 80, 24, &test_config()) {
        Ok(_) => panic!("kunci publik tidak boleh dipakai untuk auth"),
        Err(error) => error,
    };
    let text = error.to_string();
    assert!(text.contains("kunci publik"), "{text}");
    assert!(text.contains("test_user_ed25519.pub"), "{text}");
}

#[test]
fn resize_moves_the_local_grid_and_the_remote_pty() {
    let (port, _, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));

    session.resize(100, 30).unwrap();
    // The renderer compares these against its own grid, so they must follow the remote size.
    assert_eq!(session.screen().lock().unwrap().columns(), 100);
    assert_eq!(session.screen().lock().unwrap().screen_lines(), 30);
    // The test server echoes the rows it was told about via window-change.
    session.write(b"\r").unwrap();
    assert!(wait_for(&mut session, "rows=30").contains("rows=30"));
}

#[test]
fn exec_runs_a_single_command() {
    let (port, store, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let config = SshConfig {
        command: Some("run".into()),
        ..test_config()
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &config).unwrap();
    let text = wait_for(&mut session, "ran=run");
    assert!(text.contains("ran=run"), "{text}");
    assert_eq!(store.exec_output.lock().unwrap().as_str(), "run");
    assert!(
        store.shell_output.lock().unwrap().is_empty(),
        "exec tidak lewat shell_request"
    );
}

#[test]
fn jump_host_forwards_direct_tcpip() {
    let gateway = start_server();
    let target = start_server();
    // ProxyJump: the gateway dials the target; the port is freed first to avoid self-connect.
    let dialed = free_port();
    gateway
        .1
        .set_forward(dialed as u32, format!("127.0.0.1:{}", target.0));

    let hop = Endpoint {
        host: "127.0.0.1".into(),
        port: gateway.0,
        user: "jump".into(),
        auth: Auth::Password("secret".into()),
    };
    let endpoint = Endpoint {
        host: "target.internal".into(),
        port: dialed,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let mut session = SshSession::connect(&[hop], &endpoint, 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
    session.write(b"via-jump").unwrap();
    let text = wait_for(&mut session, "got=via-jump");
    assert!(text.contains("got=via-jump"), "{text}");
}

/// `--ssh ... --dump` through the real binary, not the crate API.
#[test]
fn cli_dump_prints_remote_screen() {
    let (port, _, _guard) = start_server();
    let input = std::env::temp_dir().join(format!("neoterm-cli-{port}"));
    std::fs::write(&input, b"ping\r").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args([
            "--ssh",
            &format!("127.0.0.1:{port}"),
            "--user",
            "tester",
            "--password",
            "secret",
            "--input",
            input.to_str().unwrap(),
            "--dump",
            "--timeout",
            "800",
            "--accept-any-key",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ready"), "layar:\\n{stdout}");
    assert!(stdout.contains("got=ping"), "layar:\\n{stdout}");
    let _ = std::fs::remove_file(&input);
}

/// M3: `--profile` saves sessions from the CLI into `~/.neoterm/profiles`.
#[test]
fn cli_profile_saves_and_lists_sessions() {
    let home = std::env::temp_dir().join(format!("neoterm-home-{}", free_port()));
    std::fs::create_dir_all(&home).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .args([
            "--profile",
            "--save",
            "deploy@host.example:2222",
            "--master-password",
            "hunter2",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("deploy@host.example:2222"),
        "out:\n{stdout}"
    );

    // Sessions are stored in the dossier layout; the master password is never plain.
    let sessions =
        std::fs::read_to_string(home.join(".neoterm/profiles/default/terminal/user.sessions"))
            .unwrap();
    assert!(
        sessions.contains("\"target\": \"host.example\""),
        "{sessions}"
    );
    assert!(sessions.contains("\"port\": 2222"), "{sessions}");
    let config =
        std::fs::read_to_string(home.join(".neoterm/profiles/default/user.config")).unwrap();
    assert!(!config.contains("hunter2"), "{config}");

    // `--list` on the same profile reads that session back.
    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .args(["--profile", "--list"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&listed.stdout).contains("host.example"));
    let _ = std::fs::remove_dir_all(&home);
}

/// Grab a free port: bind then release (ponytail: tiny race, fine for tests).
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

/// A `ProxyCommand` (`nc`) must carry the SSH stream end to end.
#[cfg(unix)]
#[test]
fn proxy_command_carries_the_session() {
    let (port, _, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let config = SshConfig {
        proxy_command: Some("exec nc %h %p".to_owned()),
        ..test_config()
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &config).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
    session.write(b"through-proxy").unwrap();
    assert!(wait_for(&mut session, "got=through-proxy").contains("got=through-proxy"));
}

/// `agent_forward: true` must send `auth-agent-req@openssh.com` on the shell channel.
#[test]
fn agent_forward_is_requested_on_the_shell_channel() {
    let (port, store, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let config = SshConfig {
        agent_forward: true,
        ..test_config()
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &config).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
    assert!(
        store.agent_forward_requested.load(Ordering::Relaxed),
        "server tidak menerima agent_request"
    );
}

/// An encrypted key authenticates when the passphrase is supplied, and fails without it.
#[test]
fn encrypted_key_needs_the_passphrase() {
    let (port, _, _guard) = start_server();
    let key =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys/test_user_encrypted");
    let endpoint = |passphrase: Option<&str>| Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::KeyFile {
            path: key.display().to_string(),
            passphrase: passphrase.map(str::to_owned),
        },
    };

    // No passphrase: the loader explains why instead of silently failing auth.
    let error = SshSession::connect(&[], &endpoint(None), 80, 24, &test_config())
        .err()
        .expect("kunci terenkripsi tanpa passphrase harus gagal");
    let message = error.to_string();
    assert!(message.contains("kunci privat"), "{message}");
    assert!(message.contains("keyPassphrase"), "{message}");

    // Wrong passphrase fails too; the right one connects.
    assert!(SshSession::connect(&[], &endpoint(Some("salah")), 80, 24, &test_config()).is_err());
    let mut session =
        SshSession::connect(&[], &endpoint(Some("neoterm-pass")), 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
}

/// After a completed session, `session.reconnect()` re-opens the chain onto the same screen.
#[test]
fn reconnect_reopens_the_session() {
    let (port, _, _guard) = start_server();
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password("secret".into()),
    };
    let mut session = SshSession::connect(&[], &endpoint, 80, 24, &test_config()).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
    session.write(b"first").unwrap();
    assert!(wait_for(&mut session, "got=first").contains("got=first"));

    session.reconnect(80, 24).unwrap();
    assert!(wait_for(&mut session, "ready").contains("ready"));
    session.write(b"second").unwrap();
    assert!(wait_for(&mut session, "got=second").contains("got=second"));
}
