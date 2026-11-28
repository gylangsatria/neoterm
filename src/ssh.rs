//! SSH session (russh 0.65): connect -> auth -> PTY -> shell + jump hosts (`known_hosts`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::agent::client::AgentClient;
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelWriteHalf, Disconnect};

use crate::session::{feed, Session};
use crate::term::Screen;

#[derive(Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}

#[derive(Clone)]
pub enum Auth {
    Password(String),
    /// No passphrase; the RSA hash comes from `best_supported_rsa_hash`.
    KeyFile(String),
    /// Every identity comes from `$SSH_AUTH_SOCK`.
    Agent,
}

impl Endpoint {
    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

pub struct SshConfig {
    pub term: String,
    pub keepalive: Duration,
    /// `Some` = one-shot exec (no interactive shell PTY).
    pub command: Option<String>,
    pub host_keys: HostKeys,
}

/// How to verify the server host key.
#[derive(Clone)]
pub enum HostKeys {
    /// Compare against `known_hosts`; new hosts are recorded, changed keys error out.
    KnownHosts(std::path::PathBuf),
    /// Accept any key. Only for tests or `--accept-any-key`.
    AcceptAny,
}

impl Default for HostKeys {
    fn default() -> Self {
        HostKeys::KnownHosts(default_known_hosts())
    }
}

/// `~/.ssh/known_hosts`; without HOME it falls back to relative `.ssh/known_hosts`.
fn default_known_hosts() -> std::path::PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => std::path::Path::new(&home).join(".ssh/known_hosts"),
        None => std::path::Path::new(".ssh/known_hosts").to_owned(),
    }
}

/// Expand a leading `~` through `$HOME`.
fn expand_home(path: &str) -> std::path::PathBuf {
    expand_under(path, std::env::var_os("HOME"))
}

/// `~`-expanding path helper for callers outside this module (the GUI upload dialog).
pub fn expand_home_path(path: &str) -> std::path::PathBuf {
    expand_home(path)
}

/// Pure part of [`expand_home`], testable without the environment.
fn expand_under(path: &str, home: Option<std::ffi::OsString>) -> std::path::PathBuf {
    let Some(home) = home else {
        return std::path::PathBuf::from(path);
    };
    match path.strip_prefix('~') {
        Some("") => std::path::PathBuf::from(home),
        Some(rest) if rest.starts_with('/') => std::path::Path::new(&home).join(&rest[1..]),
        _ => std::path::PathBuf::from(path),
    }
}

impl Default for SshConfig {
    fn default() -> Self {
        Self {
            term: "xterm-256color".to_owned(),
            keepalive: Duration::from_secs(30),
            command: None,
            host_keys: HostKeys::default(),
        }
    }
}

/// Host key check: new hosts are recorded, changed keys are rejected.
pub struct Client {
    host: String,
    port: u16,
    keys: HostKeys,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let HostKeys::KnownHosts(path) = &self.keys else {
            return Ok(true);
        };
        let key = server_public_key.public_key();
        if check_known_hosts_path(&self.host, self.port, &key, path)? {
            return Ok(true);
        }
        learn_known_hosts_path(&self.host, self.port, &key, path)?;
        Ok(true)
    }
}

/// Accept either `TcpStream` or `ChannelStream` (the jump-host path).
trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

/// Connect + auth one endpoint (shell & SFTP); ponytail: no jump hop yet.
pub async fn connect_authenticated(
    endpoint: &Endpoint,
    config: &SshConfig,
) -> Result<Handle<Client>, Box<dyn std::error::Error>> {
    let stream: Box<dyn Stream> = Box::new(tokio::net::TcpStream::connect(endpoint.address()).await?);
    SshSession::authenticated(endpoint, stream, config).await
}

pub struct SshSession {
    /// Handle for `block_on` from the GUI thread; dropped before `_runtime`.
    runtime: tokio::runtime::Handle,
    /// Runtime owning the reader task; it must outlive the session.
    _runtime: tokio::runtime::Runtime,
    writer: Arc<ChannelWriteHalf<client::Msg>>,
    /// Intermediate jump handles must stay alive; dropping one closes the connection.
    jumps: Vec<Handle<Client>>,
    handle: Handle<Client>,
    screen: Arc<Mutex<Screen>>,
    /// Set by the reader task when the channel hits EOF/close.
    closed: Arc<std::sync::atomic::AtomicBool>,
    exited: bool,
}

/// The part of a session without a runtime; `connect` attaches the runtime.
struct Parts {
    writer: Arc<ChannelWriteHalf<client::Msg>>,
    jumps: Vec<Handle<Client>>,
    handle: Handle<Client>,
    screen: Arc<Mutex<Screen>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl SshSession {
    /// `jumps` in order, then `target` as the final hop.
    pub fn connect(
        jumps: &[Endpoint],
        target: &Endpoint,
        columns: u16,
        rows: u16,
        config: &SshConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let chain: Vec<&Endpoint> = jumps.iter().chain(std::iter::once(target)).collect();
        let parts = runtime.block_on(Self::open(&runtime, &chain, columns, rows, config))?;
        Ok(Self {
            runtime: runtime.handle().clone(),
            writer: parts.writer,
            jumps: parts.jumps,
            handle: parts.handle,
            screen: parts.screen,
            closed: parts.closed,
            exited: false,
            _runtime: runtime,
        })
    }

    async fn open(
        runtime: &tokio::runtime::Runtime,
        chain: &[&Endpoint],
        columns: u16,
        rows: u16,
        config: &SshConfig,
    ) -> Result<Parts, Box<dyn std::error::Error>> {
        let screen = Arc::new(Mutex::new(Screen::new(columns as usize, rows as usize, 10_000)));
        let first = chain.first().ok_or("jumps + target kosong")?;

        let mut stream: Option<Box<dyn Stream>> =
            Some(Box::new(tokio::net::TcpStream::connect(first.address()).await?));
        let mut jumps = Vec::new();
        let mut handle: Option<Handle<Client>> = None;
        for endpoint in chain {
            if let Some(previous) = handle.take() {
                // ProxyJump: the next hop goes through direct-tcpip to this endpoint.
                let forwarded = previous
                    .channel_open_direct_tcpip(
                        endpoint.host.clone(),
                        endpoint.port as u32,
                        "127.0.0.1",
                        0,
                    )
                    .await?;
                jumps.push(previous);
                stream = Some(Box::new(forwarded.into_stream()));
            }
            let transport = stream.take().expect("transport sudah dibuka di atas");
            handle = Some(Self::authenticated(endpoint, transport, config).await?);
        }

        let handle = handle.expect("chain tidak kosong");
        let channel = Self::shell(&handle, columns, rows, config).await?;
        let (mut reader, writer) = channel.split();
        let writer = Arc::new(writer);
        let sink = Arc::clone(&screen);
        let replies = Arc::clone(&writer);
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::clone(&closed);
        runtime.spawn(async move {
            while let Some(message) = reader.wait().await {
                match message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        let engine = feed(&sink, &data);
                        if !engine.is_empty() {
                            let _ = replies.data_bytes(engine).await;
                        }
                    }
                    ChannelMsg::Eof | ChannelMsg::Close => break,
                    _ => {}
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });

        Ok(Parts { writer, jumps, handle, screen, closed })
    }
}


impl SshSession {
    /// Connect + authenticate (no channel) one endpoint.
    async fn authenticated(
        endpoint: &Endpoint,
        stream: Box<dyn Stream>,
        config: &SshConfig,
    ) -> Result<Handle<Client>, Box<dyn std::error::Error>> {
        let client_config = Arc::new(client::Config {
            keepalive_interval: Some(config.keepalive),
            ..client::Config::default()
        });
        let handler = Client {
            host: endpoint.host.clone(),
            port: endpoint.port,
            keys: config.host_keys.clone(),
        };
        let mut handle = client::connect_stream(client_config, stream, handler).await?;
        authenticate(&mut handle, endpoint).await?;
        Ok(handle)
    }

    /// PTY + shell/exec on the last hop.
    async fn shell(
        handle: &Handle<Client>,
        columns: u16,
        rows: u16,
        config: &SshConfig,
    ) -> Result<Channel<client::Msg>, Box<dyn std::error::Error>> {
        let channel = handle.channel_open_session().await?;
        match &config.command {
            Some(command) => channel.exec(true, command.clone()).await?,
            None => {
                channel
                    .request_pty(false, &config.term, columns as u32, rows as u32, 0, 0, &[])
                    .await?;
                channel.request_shell(true).await?;
            }
        }
        Ok(channel)
    }
}

/// Check a key file; the error text goes straight into the session dialog.
pub fn validate_identity(path: &str) -> Result<(), String> {
    load_identity(path)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Load a private key, expanding `~`; a public key or unreadable file explains itself.
fn load_identity(path: &str) -> Result<russh::keys::PrivateKey, Box<dyn std::error::Error>> {
    let path = expand_home(path);
    let name = display_name(&path);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("tidak bisa membaca kunci {name}: {error}"))?;
    if looks_like_public_key(&text) {
        let message = format!("{name} adalah kunci publik; pakai kunci privatnya (tanpa .pub)");
        return Err(message.into());
    }
    let hint = if text.contains("BEGIN ENCRYPTED") || text.contains("ENCRYPTED PRIVATE KEY") {
        "; terenkripsi: passphrase belum didukung, pakai ssh-agent"
    } else {
        ""
    };
    russh::keys::decode_secret_key(&text, None).map_err(|error| {
        format!("{name} bukan kunci privat yang bisa dibaca: {error}{hint}").into()
    })
}

/// Last path segment, so an error names the file the user typed.
fn display_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// `.pub` files, however they are formatted.
fn looks_like_public_key(text: &str) -> bool {
    let Some(first) = text.lines().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let first = first.trim();
    first.ends_with(".pub")
        || first.starts_with("---- BEGIN SSH2 PUBLIC KEY")
        || first.starts_with("ssh-")
        || first.starts_with("ecdsa-")
        || first.starts_with("sk-")
}

async fn authenticate(
    handle: &mut Handle<Client>,
    endpoint: &Endpoint,
) -> Result<(), Box<dyn std::error::Error>> {
    let ok = match &endpoint.auth {
        Auth::Password(password) => {
            handle
                .authenticate_password(endpoint.user.clone(), password.clone())
                .await?
                .success()
        }
        Auth::KeyFile(path) => {
            let key = Arc::new(load_identity(path)?);
            let hash = handle.best_supported_rsa_hash().await?.flatten();
            handle
                .authenticate_publickey(endpoint.user.clone(), PrivateKeyWithHashAlg::new(key, hash))
                .await?
                .success()
        }
        Auth::Agent => agent_auth(handle, endpoint).await?,
    };
    if !ok {
        return Err(format!("auth gagal: {}@{}", endpoint.user, endpoint.host).into());
    }
    Ok(())
}

async fn agent_auth(
    handle: &mut Handle<Client>,
    endpoint: &Endpoint,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut agent = AgentClient::connect_env().await?;
    for identity in agent.request_identities().await? {
        let public = identity.public_key().into_owned();
        let hash = if public.algorithm().is_rsa() {
            handle.best_supported_rsa_hash().await?.flatten()
        } else {
            None
        };
        if handle
            .authenticate_publickey_with(endpoint.user.clone(), public, hash, &mut agent)
            .await?
            .success()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Session for SshSession {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let writer = Arc::clone(&self.writer);
        let bytes = bytes.to_vec();
        self.runtime
            .block_on(async move { writer.data_bytes(bytes).await })
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::BrokenPipe, error.to_string()))
    }

    fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        // The local grid must follow too, otherwise the renderer keeps reusing the old size.
        self.screen
            .lock()
            .unwrap()
            .resize(columns as usize, rows as usize);
        let writer = Arc::clone(&self.writer);
        self.runtime
            .block_on(async move { writer.window_change(columns as u32, rows as u32, 0, 0).await })?;
        Ok(())
    }

    fn screen(&self) -> Arc<Mutex<Screen>> {
        Arc::clone(&self.screen)
    }

    fn poll_exit(&mut self) -> bool {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            self.exited = true;
        }
        self.exited
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        let handle = &self.handle;
        let _ = self
            .runtime
            .block_on(handle.disconnect(Disconnect::ByApplication, "bye", "en"));
        self.jumps.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form hints `~/.ssh/id_ed25519`, so the loader expands `~` itself.
    #[test]
    fn tilde_in_a_key_path_expands_through_home() {
        let home = Some(std::ffi::OsString::from("/home/me"));
        assert_eq!(
            expand_under("~/.ssh/id_rsa", home.clone()),
            std::path::PathBuf::from("/home/me/.ssh/id_rsa")
        );
        assert_eq!(expand_under("~", home.clone()), std::path::PathBuf::from("/home/me"));
        // Relative and `~user` paths are left alone.
        assert_eq!(expand_under("keys/id_rsa", home.clone()), std::path::PathBuf::from("keys/id_rsa"));
        assert_eq!(
            expand_under("~nix/.ssh/id_rsa", home.clone()),
            std::path::PathBuf::from("~nix/.ssh/id_rsa")
        );
        // No HOME, no expansion.
        assert_eq!(expand_under("~/.ssh/id_rsa", None), std::path::PathBuf::from("~/.ssh/id_rsa"));
    }

    /// `.pub` content is spotted before the decoder sees it.
    #[test]
    fn public_key_files_are_rejected_with_a_clear_error() {
        assert!(looks_like_public_key(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI... gylang@host\n"
        ));
        assert!(looks_like_public_key("ssh-rsa AAAA gylang@host\n"));
        assert!(looks_like_public_key("ecdsa-sha2-nistp256 AAAA x\n"));
        assert!(looks_like_public_key("---- BEGIN SSH2 PUBLIC KEY ----\n"));
        assert!(!looks_like_public_key(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n"
        ));
        assert!(!looks_like_public_key("   \n\t\n"));
        assert!(looks_like_public_key("id_rsa.pub\n"));
    }

    /// Errors name the file and the reason.
    #[test]
    fn identity_loader_explains_a_missing_or_public_key() {
        let dir = std::env::temp_dir().join(format!("neoterm-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("tidak-ada");
        let error = load_identity(&missing.display().to_string()).unwrap_err();
        assert!(error.to_string().contains("tidak bisa membaca"), "{error}");

        let public = dir.join("id_rsa.pub");
        std::fs::write(&public, "ssh-rsa AAAA gylang@host\n").unwrap();
        let error = load_identity(&public.display().to_string()).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("kunci publik"), "{text}");
        assert!(text.contains("id_rsa.pub"), "{text}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A real key still loads (the bundled ed25519 test key).
    #[test]
    fn identity_loader_reads_a_private_key() {
        let key =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys/test_user_ed25519");
        assert_eq!(display_name(&key), "test_user_ed25519");
        assert!(load_identity(&key.display().to_string()).is_ok());
        assert!(validate_identity(&key.display().to_string()).is_ok());
        assert!(validate_identity("tests/keys/test_user_ed25519.pub").is_err());
    }
}
