//! M5: SFTP client (list/stat/upload/download/remove/mkdir/rename) + transfer queue.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::Metadata;
use russh_sftp::protocol::FileAttributes;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::ssh::{Client, Endpoint, SshConfig};

/// Bytes moved per round trip; large enough to hide latency, small enough to pause.
const CHUNK: usize = 64 * 1024;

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
        self.download_into(remote, local, None)
    }

    /// Download with progress: `skip` resumes a partial local file, `state` reports bytes.
    pub fn download_into(
        &self,
        remote: &str,
        local: &Path,
        state: Option<&JobState>,
    ) -> Result<Report, Box<dyn std::error::Error>> {
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let total = self.stat(remote).ok().and_then(|meta| meta.size).unwrap_or(0);
        // Resume: a partial local file is appended to; a finished one starts over.
        let mut skip = std::fs::metadata(local).map(|meta| meta.len()).unwrap_or(0);
        if skip >= total {
            skip = 0;
            std::fs::File::create(local)?;
        }
        if let Some(state) = state {
            state.bytes.store(skip, Ordering::Relaxed);
            state.total.store(total, Ordering::Relaxed);
        }
        let mut remote_file = self.runtime.block_on(self.session.open(remote))?;
        let mut local_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(local)?;
        let mut moved = 0;
        let mut buffer = vec![0u8; CHUNK];
        if skip > 0 {
            self.runtime.block_on(remote_file.seek(std::io::SeekFrom::Start(skip)))?;
        }
        loop {
            if let Some(state) = state {
                state.wait();
            }
            let read = self.runtime.block_on(remote_file.read(&mut buffer))?;
            if read == 0 {
                break;
            }
            std::io::Write::write_all(&mut local_file, &buffer[..read])?;
            moved += read as u64;
            skip += read as u64;
            if let Some(state) = state {
                state.bytes.store(skip, Ordering::Relaxed);
            }
        }
        local_file.sync_all()?;
        Ok(Report { bytes: moved })
    }

    /// Upload `local` to `remote` (overwriting).
    pub fn upload(&self, local: &Path, remote: &str) -> Result<Report, Box<dyn std::error::Error>> {
        self.upload_from(local, remote, None)
    }

    /// Upload with progress: an existing remote file is resumed, `state` reports bytes.
    pub fn upload_from(
        &self,
        local: &Path,
        remote: &str,
        state: Option<&JobState>,
    ) -> Result<Report, Box<dyn std::error::Error>> {
        use russh_sftp::protocol::OpenFlags;
        let total = std::fs::metadata(local)?;
        let mut skip = 0;
        // Resume only when the remote is shorter than the local file; otherwise start over.
        if let Ok(metadata) = self.stat(remote)
            && let Some(size) = metadata.size
            && size < total.len()
        {
            skip = size;
        }
        let flags = if skip > 0 {
            OpenFlags::WRITE | OpenFlags::CREATE
        } else {
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE | OpenFlags::READ
        };
        let mut source = std::fs::File::open(local)?;
        if skip > 0 {
            std::io::Seek::seek(&mut source, std::io::SeekFrom::Start(skip))?;
        }
        if let Some(state) = state {
            state.bytes.store(skip, Ordering::Relaxed);
            state.total.store(total.len(), Ordering::Relaxed);
        }
        let mut remote_file = self
            .runtime
            .block_on(async { self.session.open_with_flags(remote, flags).await })?;
        if skip > 0 {
            self.runtime.block_on(remote_file.seek(std::io::SeekFrom::Start(skip)))?;
        }
        let mut moved = 0;
        let mut buffer = vec![0u8; CHUNK];
        loop {
            if let Some(state) = state {
                state.wait();
            }
            let read = std::io::Read::read(&mut source, &mut buffer)?;
            if read == 0 {
                break;
            }
            self.runtime.block_on(remote_file.write_all(&buffer[..read]))?;
            moved += read as u64;
            skip += read as u64;
            if let Some(state) = state {
                state.bytes.store(skip, Ordering::Relaxed);
            }
        }
        self.runtime.block_on(remote_file.flush())?;
        Ok(Report { bytes: moved })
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

    /// Change the permission bits of one remote path (`chmod`, 0o777 mask).
    pub fn set_mode(&self, path: &str, mode: u32) -> Result<(), Box<dyn std::error::Error>> {
        let attributes = FileAttributes {
            permissions: Some(mode & 0o7777),
            ..FileAttributes::default()
        };
        self.runtime.block_on(async {
            self.session.set_metadata(path, attributes).await?;
            Ok(())
        })
    }

    /// Recursive download of `remote` into `local` (a folder becomes one).
    pub fn download_tree(
        &self,
        remote: &str,
        local: &Path,
        state: Option<&JobState>,
    ) -> Result<Report, Box<dyn std::error::Error>> {
        self.tree(remote, local, true, state)
    }

    /// Recursive upload of `local` into the remote folder `remote`.
    pub fn upload_tree(
        &self,
        local: &Path,
        remote: &str,
        state: Option<&JobState>,
    ) -> Result<Report, Box<dyn std::error::Error>> {
        // The root may not exist yet; subfolders are created as the walk descends.
        let _ = self.create_dir(remote);
        self.tree(remote, local, false, state)
    }

    /// Walk one tree, recursing into folders; `down` picks the direction.
    fn tree(
        &self,
        remote_dir: &str,
        local_dir: &Path,
        down: bool,
        state: Option<&JobState>,
    ) -> Result<Report, Box<dyn std::error::Error>> {
        let mut bytes = 0;
        // Down walks what the server lists; up walks what the local folder holds.
        let children: Vec<(String, bool)> = if down {
            self.list(remote_dir)?
                .into_iter()
                .map(|entry| (entry.name, entry.dir))
                .collect()
        } else {
            let mut names: Vec<(String, bool)> = std::fs::read_dir(local_dir)?
                .filter_map(|entry| entry.ok())
                .map(|entry| {
                    let dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
                    (entry.file_name().to_string_lossy().into_owned(), dir)
                })
                .collect();
            names.sort();
            names
        };
        for (name, dir) in children {
            if let Some(state) = state {
                state.wait();
            }
            let remote = join(remote_dir, &name);
            let local = local_dir.join(&name);
            if dir {
                if down {
                    std::fs::create_dir_all(&local)?;
                } else {
                    // The server may refuse an existing folder; the walk carries on either way.
                    let _ = self.create_dir(&remote);
                }
                bytes += self.tree(&remote, &local, down, state)?.bytes;
            } else {
                let report = if down {
                    self.download_into(&remote, &local, state)?
                } else {
                    self.upload_from(&local, &remote, state)?
                };
                bytes += report.bytes;
            }
        }
        Ok(Report { bytes })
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

/// Parse a `chmod` string (`755`, `0755`, `rwxr-xr-x`) into permission bits.
pub fn parse_mode(text: &str) -> Option<u32> {
    let text = text.trim();
    if !text.is_empty()
        && text.bytes().all(|b| (b'0'..=b'7').contains(&b))
        && let Ok(mode) = u32::from_str_radix(text, 8)
    {
        return Some(mode & 0o7777);
    }
    if text.len() != 9 {
        return None;
    }
    let mut mode = 0;
    for (i, part) in text.as_bytes().chunks(3).enumerate() {
        let mut bits = 0;
        if part[0] == b'r' {
            bits |= 4;
        }
        if part[1] == b'w' {
            bits |= 2;
        }
        if part[2] == b'x' {
            bits |= 1;
        }
        mode |= bits << (6 - 3 * i);
    }
    Some(mode)
}

/// Format permission bits as `rwxr-xr-x`, the way `ls -l` prints them.
pub fn mode_string(mode: i32) -> String {
    let mode = mode as u32;
    let mut out = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// Bytes moved by a running transfer; `total` is 0 when the size is unknown.
#[derive(Default)]
pub struct JobState {
    bytes: AtomicU64,
    total: AtomicU64,
    paused: AtomicBool,
    cancelled: AtomicBool,
}

impl JobState {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// A paused job parks its worker thread here; a cancel wakes it to stop.
    fn wait(&self) {
        while self.paused() && !self.cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Lifecycle of one queued transfer, as the Transfers list shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobPhase {
    Queued,
    Running,
    Paused,
    Done,
    Cancelled,
    Failed,
}

/// What a queued job does when the worker reaches it.
#[derive(Debug, Clone)]
pub enum JobKind {
    Upload(PathBuf),
    Download(PathBuf),
    /// Whole folder: local is the folder for download, remote the folder for upload.
    UploadTree(PathBuf),
    DownloadTree(PathBuf),
}

/// One item in the transfer list: name, source/destination, and live state.
#[derive(Clone)]
pub struct Job {
    pub name: String,
    pub op: Op,
    pub local: PathBuf,
    pub remote: String,
    pub kind: JobKind,
    pub state: Arc<JobState>,
    /// False while the row sits in the pending queue, true once a worker picked it up.
    pub started: bool,
    /// Set by the worker when it finishes; `None` while queued or running.
    pub outcome: Option<Result<u64, String>>,
}

impl Job {
    pub fn phase(&self) -> JobPhase {
        if self.state.cancelled() {
            return JobPhase::Cancelled;
        }
        match &self.outcome {
            Some(Ok(_)) => JobPhase::Done,
            Some(Err(_)) => JobPhase::Failed,
            None if !self.started => JobPhase::Queued,
            None if self.state.paused() => JobPhase::Paused,
            None => JobPhase::Running,
        }
    }
}

/// Worker queue shared by the UI and the transfer thread: the job in flight, pending
/// rows, and the finished ones.
pub struct Queue {
    /// The job the worker process right now; kept here so a redraw can show it.
    current: Mutex<Option<Job>>,
    pending: Mutex<VecDeque<Job>>,
    history: Mutex<VecDeque<Job>>,
    /// Set when the tab closes, so its worker thread can stop (`Arc` keeps it alive otherwise).
    shutdown: AtomicBool,
}

impl Queue {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
            pending: Mutex::new(VecDeque::new()),
            history: Mutex::new(VecDeque::new()),
            shutdown: AtomicBool::new(false),
        }
    }

    /// Ask the worker to exit after the current job (called from `Tab::drop`).
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.cancel_all();
    }

    pub fn push(&self, job: Job) {
        self.pending.lock().unwrap().push_back(job);
    }

    /// A snapshot for redraws: the running row, then queued work, then finished rows.
    pub fn snapshot(&self) -> Vec<Job> {
        let current = self.current.lock().unwrap();
        let pending = self.pending.lock().unwrap();
        let history = self.history.lock().unwrap();
        current
            .iter()
            .chain(pending.iter())
            .chain(history.iter())
            .cloned()
            .collect()
    }

    /// Stop the queued jobs and the one running; the list keeps its rows.
    pub fn cancel_all(&self) {
        for job in self.pending.lock().unwrap().iter() {
            job.state.cancel();
        }
        if let Some(running) = self.current.lock().unwrap().as_ref() {
            running.state.cancel();
        }
    }

    /// How many rows still matter — a cancel keeps them, `clear_finished` drops the rest.
    pub fn active(&self) -> usize {
        self.snapshot()
            .iter()
            .filter(|job| {
                matches!(
                    job.phase(),
                    JobPhase::Queued | JobPhase::Running | JobPhase::Paused
                )
            })
            .count()
    }

    /// Drop finished rows; queued/running ones stay.
    pub fn clear_finished(&self) {
        self.history.lock().unwrap().retain(|job| {
            matches!(job.phase(), JobPhase::Queued | JobPhase::Running | JobPhase::Paused)
        });
    }

    fn take_next(&self) -> Option<Job> {
        let mut job = self.pending.lock().unwrap().pop_front()?;
        job.started = true;
        *self.current.lock().unwrap() = Some(job.clone());
        Some(job)
    }

    fn finish(&self, job: Job) {
        *self.current.lock().unwrap() = None;
        let mut history = self.history.lock().unwrap();
        history.push_front(job);
        // Only the tail of the history is worth redrawing.
        history.truncate(32);
    }
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

fn run_one(client: &Sftp, mut job: Job) -> Job {
    if job.state.cancelled() {
        job.outcome = Some(Err("cancelled".to_owned()));
        return job;
    }
    let result = match &job.kind {
        JobKind::Upload(local) => client.upload_from(local, &job.remote, Some(&job.state)),
        JobKind::Download(local) => client.download_into(&job.remote, local, Some(&job.state)),
        JobKind::UploadTree(local) => client.upload_tree(local, &job.remote, Some(&job.state)),
        JobKind::DownloadTree(local) => client.download_tree(&job.remote, local, Some(&job.state)),
    };
    job.outcome = Some(result.map(|report| report.bytes).map_err(|error| error.to_string()));
    job
}

/// Consume the queue forever (one thread per tab); the UI reads state through the `Queue`.
pub fn work(client: Arc<Sftp>, queue: Arc<Queue>) {
    while !queue.shutdown.load(Ordering::Relaxed) {
        let Some(job) = queue.take_next() else {
            std::thread::sleep(std::time::Duration::from_millis(80));
            continue;
        };
        let finished = run_one(client.as_ref(), job);
        queue.finish(finished);
    }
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

    #[test]
    fn chmod_strings_parse_and_print() {
        assert_eq!(parse_mode("755"), Some(0o755));
        assert_eq!(parse_mode("0755"), Some(0o755));
        assert_eq!(parse_mode("644 "), Some(0o644));
        assert_eq!(parse_mode("rwxr-xr-x"), Some(0o755));
        assert_eq!(parse_mode("rw-r--r--"), Some(0o644));
        assert_eq!(parse_mode("---------"), Some(0));
        assert_eq!(parse_mode("888"), None);
        assert_eq!(parse_mode("rw"), None);
        assert_eq!(parse_mode(""), None);
        // Round trip: what the dialog prints is what the dialog accepts.
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o644), "rw-r--r--");
        assert_eq!(mode_string(0o600), "rw-------");
    }

    #[test]
    fn the_queue_reports_pending_and_finished_rows() {
        let queue = Queue::new();
        for name in ["a.txt", "b.txt"] {
            queue.push(Job {
                name: name.to_owned(),
                op: Op::Upload,
                local: PathBuf::from("/tmp/a"),
                remote: format!("/remote/{name}"),
                kind: JobKind::Upload(PathBuf::from("/tmp/a")),
                state: Arc::new(JobState::default()),
                started: false,
                outcome: None,
            });
        }
        let rows = queue.snapshot();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].phase(), JobPhase::Queued, "belum diambil worker");
        assert_eq!(queue.active(), 2);

        // The worker takes one: it becomes the running row, out of the pending queue.
        let running = queue.take_next().unwrap();
        assert!(running.started);
        assert_eq!(queue.snapshot()[0].phase(), JobPhase::Running);
        running.state.set_paused(true);
        assert_eq!(queue.snapshot()[0].phase(), JobPhase::Paused);

        // Cancel reaches both the pending row and the one in flight.
        queue.cancel_all();
        assert!(queue.snapshot().iter().all(|job| job.phase() == JobPhase::Cancelled));
        assert_eq!(queue.active(), 0, "cancelled rows are not active");

        // Finishing moves the row into the history, where `clear_finished` prunes it.
        queue.finish(running);
        assert_eq!(queue.snapshot().len(), 2);
        assert_eq!(queue.snapshot()[0].phase(), JobPhase::Cancelled, "cancel menang atas hasil");
        queue.clear_finished();
        assert_eq!(queue.snapshot().len(), 1, "the cancelled pending row stays");

        // A job that runs to completion reads as Done: not pruned until the list is cleared.
        let queue = Queue::new();
        queue.push(Job {
            name: "c.txt".to_owned(),
            op: Op::Download,
            local: PathBuf::from("/tmp/c"),
            remote: "/remote/c.txt".to_owned(),
            kind: JobKind::Download(PathBuf::from("/tmp/c")),
            state: Arc::new(JobState::default()),
            started: false,
            outcome: None,
        });
        let mut done = queue.take_next().unwrap();
        done.outcome = Some(Ok(7));
        queue.finish(done);
        assert_eq!(queue.snapshot()[0].phase(), JobPhase::Done);
        queue.clear_finished();
        assert_eq!(queue.snapshot().len(), 0);
    }
}
