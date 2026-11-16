//! Sesi SSH (russh 0.65): connect → auth → PTY → shell, plus jump host berantai.
//!
//! Engine terminal (`Screen`) sama seperti sesi lokal; yang berbeda hanya
//! transport. Balasan engine (DA/DSR) dikembalikan ke kanal SSH.
//!
//! ponytail: verifikasi host key lewat `known_hosts` (host baru langsung dicatat);
//! prompt "terima key baru?" dan `~/.ssh/config` belum ada — tambah kalau perlu.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::agent::client::AgentClient;
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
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
    /// Tanpa passphrase; hash RSA diambil dari `best_supported_rsa_hash`.
    KeyFile(String),
    /// Semua identitas dari `$SSH_AUTH_SOCK`.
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
    /// `Some` = exec sekali jalan (tanpa PTY shell interaktif).
    pub command: Option<String>,
    pub host_keys: HostKeys,
}

/// Cara memverifikasi host key server.
#[derive(Clone)]
pub enum HostKeys {
    /// Bandingkan dengan `known_hosts`; host baru dicatat, key yang berubah = error.
    KnownHosts(std::path::PathBuf),
    /// Terima key apa pun. Hanya untuk test atau `--accept-any-key`.
    AcceptAny,
}

impl Default for HostKeys {
    fn default() -> Self {
        HostKeys::KnownHosts(default_known_hosts())
    }
}

/// `~/.ssh/known_hosts`; tanpa HOME jatuh ke relatif `.ssh/known_hosts`.
fn default_known_hosts() -> std::path::PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => std::path::Path::new(&home).join(".ssh/known_hosts"),
        None => std::path::Path::new(".ssh/known_hosts").to_owned(),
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

/// Verifikasi host key: host baru dicatat, host yang key-nya berubah ditolak.
struct Client {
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

/// Terima `TcpStream` maupun `ChannelStream` (jalur jump host).
trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

pub struct SshSession {
    /// Handle untuk `block_on` dari thread GUI; di-drop sebelum `_runtime`.
    runtime: tokio::runtime::Handle,
    /// Runtime pemilik task pembaca; harus hidup selama sesi.
    _runtime: tokio::runtime::Runtime,
    writer: Arc<ChannelWriteHalf<client::Msg>>,
    /// Handle lompatan antara harus tetap hidup; drop = tutup koneksi.
    jumps: Vec<Handle<Client>>,
    handle: Handle<Client>,
    screen: Arc<Mutex<Screen>>,
    /// Di-set oleh task pembaca saat kanal EOF/close.
    closed: Arc<std::sync::atomic::AtomicBool>,
    exited: bool,
}

/// Bagian sesi yang belum punya runtime; `connect` yang menempelkan runtime-nya.
struct Parts {
    writer: Arc<ChannelWriteHalf<client::Msg>>,
    jumps: Vec<Handle<Client>>,
    handle: Handle<Client>,
    screen: Arc<Mutex<Screen>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl SshSession {
    /// `jumps` berurutan, lalu `target` sebagai lompatan terakhir.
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
                // ProxyJump: hop berikutnya lewat direct-tcpip ke endpoint ini.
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
    /// Connect + authenticate (tanpa kanal) satu endpoint.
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

    /// PTY + shell/exec pada hop terakhir.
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
            let key = Arc::new(load_secret_key(path, None)?);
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
