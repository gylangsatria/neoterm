//! M5: SFTP client (list/stat/upload/download/remove/mkdir/rename) + transfer queue.

use std::path::{Path, PathBuf};

use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::Metadata;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::ssh::{Client, Endpoint, SshConfig};

/// One directory entry: name, size, is-directory flag, permissions (0o777).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub dir: bool,
    pub mode: i32,
}

/// Transfer result: byte count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub bytes: u64,
}

/// SFTP client on top of an already authenticated SSH session.
pub struct Sftp {
    runtime: tokio::runtime::Runtime,
    session: SftpSession,
    /// The SSH handle must stay alive while the SFTP channel is used.
    _handle: russh::client::Handle<Client>,
}

impl Sftp {
    /// Open the `sftp` subsystem via `endpoint` (same auth + host key as `ssh`).
    pub fn connect(endpoint: &Endpoint, config: &SshConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
        let (handle, session) = runtime.block_on(async {
            let handle = crate::ssh::connect_authenticated(endpoint, config).await?;
            let channel = handle.channel_open_session().await?;
            channel.request_subsystem(true, "sftp").await?;
            let session = SftpSession::new(channel.into_stream()).await?;
            Ok::<_, Box<dyn std::error::Error>>((handle, session))
        })?;
        Ok(Self { runtime, session, _handle: handle })
    }

    /// Directory listing of `path`, sorted: folders first, then by name.
    pub fn list(&self, path: &str) -> Result<Vec<Entry>, Box<dyn std::error::Error>> {
        self.runtime.block_on(async {
            let mut entries = Vec::new();
            for item in self.session.read_dir(path).await? {
                let metadata = item.metadata();
                entries.push(Entry {
                    name: item.file_name().to_string(),
                    size: metadata.size.unwrap_or(0),
                    dir: item.file_type().is_dir(),
                    mode: (metadata.permissions.unwrap_or(0) & 0o777) as i32,
                });
            }
            entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
            Ok(entries)
        })
    }

    /// Download `remote` to `local` (overwriting), creating the parent dir if needed.
    pub fn download(&self, remote: &str, local: &Path) -> Result<Report, Box<dyn std::error::Error>> {
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut remote_file = self.runtime.block_on(self.session.open(remote))?;
        let mut buffer = Vec::new();
        self.runtime.block_on(remote_file.read_to_end(&mut buffer))?;
        std::fs::write(local, &buffer)?;
        Ok(Report { bytes: buffer.len() as u64 })
    }

    /// Upload `local` to `remote` (overwriting).
    pub fn upload(&self, local: &Path, remote: &str) -> Result<Report, Box<dyn std::error::Error>> {
        let data = std::fs::read(local)?;
        let mut remote_file = self.runtime.block_on(async {
            self.session
                .open_with_flags(
                    remote,
                    russh_sftp::protocol::OpenFlags::CREATE
                        | russh_sftp::protocol::OpenFlags::TRUNCATE
                        | russh_sftp::protocol::OpenFlags::WRITE
                        | russh_sftp::protocol::OpenFlags::READ,
                )
                .await
        })?;
        self.runtime.block_on(remote_file.write_all(&data))?;
        self.runtime.block_on(remote_file.flush())?;
        Ok(Report { bytes: data.len() as u64 })
    }

    /// Metadata for one path (size, permissions).
    pub fn stat(&self, path: &str) -> Result<Metadata, Box<dyn std::error::Error>> {
        Ok(self.runtime.block_on(self.session.metadata(path))?)
    }

    /// Remove a remote file.
    pub fn remove(&self, path: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.runtime.block_on(async {
            self.session.remove_file(path).await?;
            Ok(())
        })
    }

    /// Create one remote folder (no `-p`: the parent must exist).
    pub fn create_dir(&self, path: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.runtime.block_on(async {
            self.session.create_dir(path).await?;
            Ok(())
        })
    }

    /// Remove one remote folder (must be empty; no recursion).
    pub fn remove_dir(&self, path: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.runtime.block_on(async {
            self.session.remove_dir(path).await?;
            Ok(())
        })
    }

    /// Rename/move a remote path.
    pub fn rename(&self, from: &str, to: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.runtime.block_on(async {
            self.session.rename(from, to).await?;
            Ok(())
        })
    }
}

/// Join a POSIX remote path with a child name (`/` + `etc` -> `/etc`).
pub fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() || parent == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", parent.trim_end_matches('/'), name)
    }
}

/// Parent of a remote POSIX path; `None` at the root, so the UI can stop there.
pub fn parent_of(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return None;
    }
    match path.rsplit_once('/') {
        Some(("", _)) => Some("/".to_owned()),
        Some((parent, _)) => Some(parent.to_owned()),
        None => Some(".".to_owned()),
    }
}

/// Remote path for an upload: the local file's name, placed inside `folder`.
pub fn upload_target(folder: &str, local: &std::path::Path) -> String {
    let name = local
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "upload".to_owned());
    crate::sftp::join(folder, &name)
}

/// Human-readable byte count for the remote pane (`1536` -> `1.5 KiB`).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Upload,
    Download,
}

/// One transfer queue item.
#[derive(Debug, Clone)]
pub struct Xfer {
    pub op: Op,
    pub local: PathBuf,
    pub remote: String,
}

/// Result of one item: byte count, or a failure message.
pub type XferResult = Result<u64, String>;

/// Run the queue in order; results line up with the input (ponytail: parallel for big transfers).
pub fn run_queue(client: &Sftp, queue: &[Xfer]) -> Vec<XferResult> {
    queue
        .iter()
        .map(|item| {
            match item.op {
                Op::Download => client.download(&item.remote, &item.local),
                Op::Upload => client.upload(&item.local, &item.remote),
            }
            .map(|report| report.bytes)
            .map_err(|error| error.to_string())
        })
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_join_and_walk_back_to_root() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("", "etc"), "/etc");
        assert_eq!(join("/etc/", "hosts"), "/etc/hosts");
        assert_eq!(parent_of("/etc/hosts").as_deref(), Some("/etc"));
        assert_eq!(parent_of("/etc").as_deref(), Some("/"));
        // The root has no parent, so the UI stops there instead of climbing forever.
        assert_eq!(parent_of("/"), None);
        assert_eq!(parent_of(""), None);
        // A bare relative name has no slash, so its parent is the current directory.
        assert_eq!(parent_of("foo").as_deref(), Some("."));
    }

    #[test]
    fn an_upload_keeps_the_local_file_name_in_the_remote_folder() {
        let local = std::path::Path::new("/home/me/Downloads/backup.tar.gz");
        assert_eq!(upload_target("/srv/data", local), "/srv/data/backup.tar.gz");
        assert_eq!(upload_target("/", local), "/backup.tar.gz");
        assert_eq!(upload_target(".", local), "./backup.tar.gz");
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MiB");
    }
}
