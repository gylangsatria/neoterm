//! Local PTY session: reader thread -> `Screen`, writer for input (`--record`).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::term::Screen;

/// `PROMPT_COMMAND` that flushes bash history every prompt; composed with, not over, any existing one.
fn live_history_env(program: &str, existing: Option<&str>) -> Option<String> {
    let name = std::path::Path::new(program).file_name()?.to_str()?;
    if name != "bash" {
        return None;
    }
    Some(match existing {
        Some(current) if !current.is_empty() => format!("{current}; history -a"),
        _ => "history -a".to_owned(),
    })
}

/// How long `stop` waits for the reader thread to see EOF before letting it go.
const READER_JOIN_TIMEOUT: Duration = Duration::from_secs(1);

pub struct LocalSession {
    master: Option<Box<dyn MasterPty>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child>,
    reader: Option<JoinHandle<()>>,
    screen: Option<Arc<Mutex<Screen>>>,
}

/// Poll a handle until it finishes; `false` leaves the thread detached.
fn wait_finished(handle: &JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

impl LocalSession {
    pub fn spawn(
        program: &str,
        args: &[String],
        columns: u16,
        rows: u16,
        cwd: Option<String>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let pty = native_pty_system().openpty(PtySize {
            rows,
            cols: columns,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.env("TERM", "xterm-256color");
        let existing = std::env::var("PROMPT_COMMAND").ok();
        if let Some(value) = live_history_env(program, existing.as_deref()) {
            command.env("PROMPT_COMMAND", value);
        }
        if let Some(path) = cwd {
            command.cwd(path);
        }
        let child = pty.slave.spawn_command(command)?;

        let writer = Arc::new(Mutex::new(pty.master.take_writer()?));
        let mut output = pty.master.try_clone_reader()?;

        let screen = Arc::new(Mutex::new(Screen::new(
            columns as usize,
            rows as usize,
            10_000,
        )));
        let sink = Arc::clone(&screen);
        let replies_out = Arc::clone(&writer);
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match output.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let replies = crate::session::feed(&sink, &buf[..n]);
                        // DA/DSR replies must go back to the program.
                        if !replies.is_empty() {
                            let _ = replies_out.lock().unwrap().write_all(&replies);
                        }
                    }
                }
            }
        });

        Ok(Self {
            master: Some(pty.master),
            writer,
            child,
            reader: Some(reader),
            screen: Some(screen),
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(bytes)?;
        writer.flush()
    }

    pub fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        let size = PtySize {
            rows,
            cols: columns,
            pixel_width: 0,
            pixel_height: 0,
        };
        if let Some(master) = &self.master {
            master.resize(size)?;
        }
        if let Some(screen) = &self.screen {
            screen
                .lock()
                .unwrap()
                .resize(columns as usize, rows as usize);
        }
        Ok(())
    }

    pub fn screen(&self) -> Arc<Mutex<Screen>> {
        Arc::clone(self.screen.as_ref().expect("screen sudah diambil"))
    }

    /// Child's working directory from `/proc/<pid>/cwd`; the fallback when the shell sends no OSC 7.
    pub fn cwd(&self) -> Option<String> {
        let pid = self.child.process_id()?;
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        Some(cwd.to_string_lossy().into_owned())
    }

    /// Wait for the process; `false` on timeout.
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Check the process without blocking (renderer calls this every frame).
    pub fn poll_exit(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Take the final grid, killing the process if still alive.
    pub fn into_screen(mut self) -> Screen {
        self.stop();
        let screen = self.screen.take().expect("screen sudah diambil");
        Arc::into_inner(screen)
            .expect("reader thread masih memegang screen")
            .into_inner()
            .unwrap()
    }

    fn stop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        // ConPTY keeps the output pipe open until `ClosePseudoConsole`, so the
        // reader only sees EOF once the master is gone; join it after that.
        self.master.take();
        if let Some(reader) = self.reader.take() {
            if wait_finished(&reader, READER_JOIN_TIMEOUT) {
                let _ = reader.join();
            }
        }
    }
}

impl crate::session::Session for LocalSession {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        LocalSession::write(self, bytes)
    }

    fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        LocalSession::resize(self, columns, rows)
    }

    fn screen(&self) -> Arc<Mutex<Screen>> {
        LocalSession::screen(self)
    }

    fn poll_exit(&mut self) -> bool {
        LocalSession::poll_exit(self)
    }

    fn cwd(&self) -> Option<String> {
        LocalSession::cwd(self)
    }
}

impl Drop for LocalSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_flush_only_touches_bash() {
        assert_eq!(
            live_history_env("bash", None).as_deref(),
            Some("history -a")
        );
        assert_eq!(
            live_history_env("/bin/bash", None).as_deref(),
            Some("history -a")
        );
        // A shell that already writes live is left alone.
        assert_eq!(live_history_env("zsh", None), None);
        assert_eq!(live_history_env("fish", None), None);
    }

    #[test]
    fn history_flush_composes_with_an_existing_prompt_command() {
        assert_eq!(
            live_history_env("bash", Some("__bp_install")).as_deref(),
            Some("__bp_install; history -a")
        );
        assert_eq!(
            live_history_env("bash", Some("")).as_deref(),
            Some("history -a")
        );
    }

    #[test]
    fn wait_finished_gives_up_on_a_stuck_reader() {
        let stuck = std::thread::spawn(|| std::thread::sleep(Duration::from_secs(30)));
        assert!(!wait_finished(&stuck, Duration::from_millis(50)));
        let done = std::thread::spawn(|| {});
        assert!(wait_finished(&done, Duration::from_secs(1)));
        let _ = done.join();
    }

    /// A grandchild still holding the slave keeps the reader from EOF; drop must not wait on it.
    #[cfg(unix)]
    #[test]
    fn dropping_a_session_with_a_live_grandchild_returns_promptly() {
        let session = LocalSession::spawn(
            "sh",
            &["-c".to_owned(), "(trap '' HUP; sleep 5) & wait".to_owned()],
            80,
            24,
            None,
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        drop(session);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// bash sends no OSC 7, so the header's cwd comes from `/proc`; that path is checked here.
    #[cfg(target_os = "linux")]
    #[test]
    fn cwd_falls_back_to_proc_for_a_local_shell() {
        let want = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let session = LocalSession::spawn(
            "sh",
            &["-c".to_owned(), format!("cd {}; sleep 3", want.display())],
            80,
            24,
            None,
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let got = session
            .cwd()
            .and_then(|cwd| std::fs::canonicalize(cwd).ok());
        assert_eq!(got, Some(want));
    }
}
