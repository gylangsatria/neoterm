//! M5: SFTP client (list/stat/upload/download/remove) + transfer queue.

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
