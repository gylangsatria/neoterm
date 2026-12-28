//! SSH session (russh 0.65): connect -> auth -> PTY -> shell + jump hosts (`known_hosts`).

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::agent::client::AgentClient;
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelOpenFailure, ChannelWriteHalf, Disconnect};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::session::{Session, feed};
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
    /// Key file; `passphrase` unlocks an encrypted key (`session.keyPassphrase`).
    KeyFile {
        path: String,
        passphrase: Option<String>,
    },
    /// Every identity comes from `$SSH_AUTH_SOCK`.
    Agent,
}

impl Endpoint {
    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

#[derive(Clone)]
pub struct SshConfig {
    pub term: String,
    pub keepalive: Duration,
    /// `Some` = one-shot exec (no interactive shell PTY).
    pub command: Option<String>,
    pub host_keys: HostKeys,
    /// Forward `$SSH_AUTH_SOCK` to the server (`ssh.agentForwarding`).
    pub agent_forward: bool,
    /// `session.proxyCommand`: a program dialed for the TCP tunnel (`%h`/`%p`/`%r` expanded).
    pub proxy_command: Option<String>,
    /// Auto-reconnect attempts after a drop (0 = off).
    pub reconnect: u32,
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

/// `~/.ssh/known_hosts`; without a home dir it falls back to relative `.ssh/known_hosts`.
fn default_known_hosts() -> std::path::PathBuf {
    match crate::platform::home_dir() {
        Some(home) => home.join(".ssh").join("known_hosts"),
        None => std::path::Path::new(".ssh/known_hosts").to_owned(),
    }
}

/// Expand a leading `~` through the home dir.
fn expand_home(path: &str) -> std::path::PathBuf {
    expand_under(
        path,
        crate::platform::home_dir().map(|home| home.into_os_string()),
    )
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
            agent_forward: false,
            proxy_command: None,
            reconnect: 0,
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

    /// Bridge a forwarded agent channel to `$SSH_AUTH_SOCK` (raw byte copy, no agent awareness).
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<russh::client::Msg>,
        reply: russh::client::ChannelOpenHandle,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        let Ok(agent) = connect_agent().await else {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let mut agent = agent.into_inner();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
        });
        Ok(())
    }
}

/// `session.proxyCommand` expansion: `%h` host, `%p` port, `%r` user.
pub fn expand_proxy_command(command: &str, endpoint: &Endpoint) -> String {
    command
        .replace("%h", &endpoint.host)
        .replace("%p", &endpoint.port.to_string())
        .replace("%r", &endpoint.user)
}

/// Accept either `TcpStream` or `ChannelStream` (the jump-host path).
trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

/// A `ProxyCommand`'s stdio: child stdin is the write side, stdout the read side.
struct ProxyStdio {
    _child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::process::ChildStdout,
}

impl AsyncRead for ProxyStdio {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ProxyStdio {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stdin).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_shutdown(cx)
    }
}

/// Open the TCP tunnel to `endpoint`, through `ProxyCommand` when configured.
async fn transport(
    endpoint: &Endpoint,
    config: &SshConfig,
) -> Result<Box<dyn Stream>, Box<dyn std::error::Error>> {
    let command = match &config.proxy_command {
        Some(command) => expand_proxy_command(command, endpoint),
        None => {
            let stream = tokio::net::TcpStream::connect(endpoint.address()).await?;
            // We go through `connect_stream`, so russh never sets this; without it Nagle stalls each keystroke.
            stream.set_nodelay(true)?;
            return Ok(Box::new(stream));
        }
    };
    let (shell, shell_args) = crate::platform::proxy_shell();
    let mut child = tokio::process::Command::new(shell)
        .args(shell_args)
        .arg(&command)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map_err(|error| format!("proxy command gagal dijalankan: {error}"))?;
    let stdin = child.stdin.take().ok_or("proxy command tanpa stdin")?;
    let stdout = child.stdout.take().ok_or("proxy command tanpa stdout")?;
    Ok(Box::new(ProxyStdio {
        _child: child,
        stdin,
        stdout,
    }))
}

/// Connect + auth one endpoint (shell & SFTP).
pub async fn connect_authenticated(
    endpoint: &Endpoint,
    config: &SshConfig,
) -> Result<Handle<Client>, Box<dyn std::error::Error>> {
    let stream = transport(endpoint, config).await?;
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
    /// `Arc` so the sysmon worker can hold the handle without borrowing the session.
    handle: Arc<Handle<Client>>,
    screen: Arc<Mutex<Screen>>,
    /// Set by the reader task when the channel hits EOF/close.
    closed: Arc<std::sync::atomic::AtomicBool>,
    exited: bool,
    /// Reconnect: the whole chain (jumps then target) + the connect options.
    chain: Vec<Endpoint>,
    config: SshConfig,
}

/// The part of a session without a runtime; `connect` attaches the runtime.
struct Parts {
    writer: Arc<ChannelWriteHalf<client::Msg>>,
    jumps: Vec<Handle<Client>>,
    handle: Handle<Client>,
    screen: Arc<Mutex<Screen>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
    chain: Vec<Endpoint>,
    config: SshConfig,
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
        let chain: Vec<Endpoint> = jumps
            .iter()
            .chain(std::iter::once(target))
            .cloned()
            .collect();
        let screen = Arc::new(Mutex::new(Screen::new(
            columns as usize,
            rows as usize,
            10_000,
        )));
        let parts = runtime.block_on(Self::open(
            &chain,
            columns,
            rows,
            config,
            Arc::clone(&screen),
        ))?;
        Ok(Self {
            runtime: runtime.handle().clone(),
            writer: parts.writer,
            jumps: parts.jumps,
            handle: Arc::new(parts.handle),
            screen: parts.screen,
            closed: parts.closed,
            chain: parts.chain,
            config: parts.config,
            exited: false,
            _runtime: runtime,
        })
    }

    async fn open(
        chain: &[Endpoint],
        columns: u16,
        rows: u16,
        config: &SshConfig,
        screen: Arc<Mutex<Screen>>,
    ) -> Result<Parts, Box<dyn std::error::Error>> {
        screen
            .lock()
            .unwrap()
            .resize(columns as usize, rows as usize);
        let first = chain.first().ok_or("jumps + target kosong")?;

        let mut stream: Option<Box<dyn Stream>> = Some(transport(first, config).await?);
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
            let pipe = stream.take().expect("transport sudah dibuka di atas");
            handle = Some(Self::authenticated(endpoint, pipe, config).await?);
        }

        let handle = handle.expect("chain tidak kosong");
        let channel = Self::shell(&handle, columns, rows, config).await?;
        let (mut reader, writer) = channel.split();
        let writer = Arc::new(writer);
        let sink = Arc::clone(&screen);
        let replies = Arc::clone(&writer);
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::clone(&closed);
        tokio::spawn(async move {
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

        Ok(Parts {
            writer,
            jumps,
            handle,
            screen,
            closed,
            chain: chain.to_vec(),
            config: config.clone(),
        })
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
        // Ask the server to forward the agent before the shell starts using it.
        if config.agent_forward {
            channel.agent_forward(false).await?;
        }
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

/// Read `/proc/stat` + `/proc/meminfo` over one exec channel; parsed by `sysmon::feed`.
async fn remote_sample(handle: &Handle<Client>) -> Result<String, Box<dyn std::error::Error>> {
    let mut channel = handle.channel_open_session().await?;
    channel
        .exec(true, "cat /proc/stat; cat /proc/meminfo".to_owned())
        .await?;
    let mut out = Vec::new();
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::Eof | ChannelMsg::Close => break,
            _ => {}
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Check a key file; the error text goes straight into the session dialog.
pub fn validate_identity(path: &str, passphrase: Option<&str>) -> Result<(), String> {
    load_identity(path, passphrase)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Load a private key, expanding `~`; a public key or unreadable file explains itself.
fn load_identity(
    path: &str,
    passphrase: Option<&str>,
) -> Result<russh::keys::PrivateKey, Box<dyn std::error::Error>> {
    let path = expand_home(path);
    let name = display_name(&path);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("tidak bisa membaca kunci {name}: {error}"))?;
    if looks_like_public_key(&text) {
        let message = format!("{name} adalah kunci publik; pakai kunci privatnya (tanpa .pub)");
        return Err(message.into());
    }
    russh::keys::decode_secret_key(&text, passphrase).map_err(|error| {
        // OpenSSH's encrypted keys keep the plain header, so key the hint off the error text.
        let encrypted = error.to_string().to_ascii_lowercase().contains("encrypt");
        let hint = if encrypted && passphrase.is_none() {
            "; kunci terenkripsi: isi `session.keyPassphrase` atau pakai ssh-agent"
        } else {
            ""
        };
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
        Auth::Password(password) => handle
            .authenticate_password(endpoint.user.clone(), password.clone())
            .await?
            .success(),
        Auth::KeyFile { path, passphrase } => {
            let key = Arc::new(load_identity(path, passphrase.as_deref())?);
            let hash = handle.best_supported_rsa_hash().await?.flatten();
            handle
                .authenticate_publickey(
                    endpoint.user.clone(),
                    PrivateKeyWithHashAlg::new(key, hash),
                )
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

type DynAgent = AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>>;

/// Agent from `$SSH_AUTH_SOCK` (Unix socket) or the OpenSSH named pipe on Windows.
async fn connect_agent() -> Result<DynAgent, russh::keys::Error> {
    #[cfg(unix)]
    {
        Ok(AgentClient::connect_env().await?.dynamic())
    }
    #[cfg(windows)]
    {
        let path = std::env::var_os("SSH_AUTH_SOCK")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into());
        Ok(AgentClient::connect_named_pipe(path).await?.dynamic())
    }
}

async fn agent_auth(
    handle: &mut Handle<Client>,
    endpoint: &Endpoint,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut agent = connect_agent().await?;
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

impl SshSession {
    /// Re-open the whole chain into the same `Screen` (used by `Terminal.ReconnectSession`).
    pub fn reopen(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        let screen = Arc::clone(&self.screen);
        screen.lock().unwrap().reset();
        let parts = self.runtime.block_on(Self::open(
            &self.chain,
            columns,
            rows,
            &self.config,
            Arc::clone(&screen),
        ))?;
        // Drop the old handle/jumps only after the new ones exist.
        self.writer = parts.writer;
        self.jumps = parts.jumps;
        self.handle = Arc::new(parts.handle);
        self.closed = parts.closed;
        self.exited = false;
        Ok(())
    }

    /// Rewind for a retry: viewer back to the bottom, input locked until the screen is refreshed.
    fn rewind(&mut self) {
        self.screen.lock().unwrap().reset();
        self.closed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.exited = false;
    }
}

impl Session for SshSession {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        // A dead channel: try the configured reconnects once before giving up on this write.
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) && self.config.reconnect > 0 {
            self.rewind();
            for _ in 0..self.config.reconnect {
                let (columns, rows) = {
                    let screen = self.screen.lock().unwrap();
                    (screen.columns() as u16, screen.screen_lines() as u16)
                };
                if self.reopen(columns, rows).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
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
        self.runtime.block_on(async move {
            writer
                .window_change(columns as u32, rows as u32, 0, 0)
                .await
        })?;
        Ok(())
    }

    fn screen(&self) -> Arc<Mutex<Screen>> {
        Arc::clone(&self.screen)
    }

    fn reconnect(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        self.reopen(columns, rows)
    }

    fn poll_exit(&mut self) -> bool {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            self.exited = true;
        }
        self.exited
    }

    fn sysmon_peer(&self) -> Option<String> {
        self.chain.last().map(|endpoint| endpoint.host.clone())
    }

    fn spawn_sysmon(&self, sender: std::sync::mpsc::Sender<String>) -> bool {
        let handle = Arc::clone(&self.handle);
        let closed = Arc::clone(&self.closed);
        self.runtime.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if closed.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                match tokio::time::timeout(Duration::from_secs(2), remote_sample(&handle)).await {
                    Ok(Ok(text)) => {
                        if sender.send(text).is_err() {
                            break;
                        }
                    }
                    Ok(Err(_)) | Err(_) => break,
                }
            }
        });
        true
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        let handle = &self.handle;
        // A dead link must not hold the window open; give the goodbye half a second.
        let _ = self.runtime.block_on(async {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                handle.disconnect(Disconnect::ByApplication, "bye", "en"),
            )
            .await;
        });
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
        assert_eq!(
            expand_under("~", home.clone()),
            std::path::PathBuf::from("/home/me")
        );
        // Relative and `~user` paths are left alone.
        assert_eq!(
            expand_under("keys/id_rsa", home.clone()),
            std::path::PathBuf::from("keys/id_rsa")
        );
        assert_eq!(
            expand_under("~nix/.ssh/id_rsa", home.clone()),
            std::path::PathBuf::from("~nix/.ssh/id_rsa")
        );
        // No HOME, no expansion.
        assert_eq!(
            expand_under("~/.ssh/id_rsa", None),
            std::path::PathBuf::from("~/.ssh/id_rsa")
        );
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
        let error = load_identity(&missing.display().to_string(), None).unwrap_err();
        assert!(error.to_string().contains("tidak bisa membaca"), "{error}");

        let public = dir.join("id_rsa.pub");
        std::fs::write(&public, "ssh-rsa AAAA gylang@host\n").unwrap();
        let error = load_identity(&public.display().to_string(), None).unwrap_err();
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
        assert!(load_identity(&key.display().to_string(), None).is_ok());
        assert!(validate_identity(&key.display().to_string(), None).is_ok());
        assert!(validate_identity("tests/keys/test_user_ed25519.pub", None).is_err());
    }

    /// `%h`/`%p`/`%r` in a ProxyCommand expand from the endpoint.
    #[test]
    fn proxy_command_expands_placeholders() {
        let endpoint = Endpoint {
            host: "host.internal".into(),
            port: 2222,
            user: "deploy".into(),
            auth: Auth::Agent,
        };
        assert_eq!(
            expand_proxy_command("nc %h %p -l -u %r", &endpoint),
            "nc host.internal 2222 -l -u deploy"
        );
    }
}
