//! Sesi lokal lewat PTY: reader thread → `Screen`, writer untuk input.
//!
//! Ini jalur yang sama yang nanti dipakai renderer GUI, dipakai sekarang untuk
//! `--record` (menjalankan `vi`/`htop` nyata tanpa GUI).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

use crate::term::Screen;

pub struct LocalSession {
    master: Box<dyn MasterPty>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child>,
    reader: Option<JoinHandle<()>>,
    screen: Option<Arc<Mutex<Screen>>>,
}

impl LocalSession {
    pub fn spawn(
        program: &str,
        args: &[String],
        columns: u16,
        rows: u16,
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
                        let replies = {
                            let mut screen = sink.lock().unwrap();
                            screen.feed(&buf[..n]);
                            screen.events().take_replies()
                        };
                        // Jawaban DA/DSR harus kembali ke program.
                        if !replies.is_empty() {
                            let _ = replies_out.lock().unwrap().write_all(&replies);
                        }
                    }
                }
            }
        });

        Ok(Self {
            master: pty.master,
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
        let size = PtySize { rows, cols: columns, pixel_width: 0, pixel_height: 0 };
        self.master.resize(size)?;
        if let Some(screen) = &self.screen {
            screen.lock().unwrap().resize(columns as usize, rows as usize);
        }
        Ok(())
    }

    pub fn screen(&self) -> Arc<Mutex<Screen>> {
        Arc::clone(self.screen.as_ref().expect("screen sudah diambil"))
    }

    /// Tunggu proses selesai; `false` kalau timeout.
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

    /// Cek proses tanpa memblokir (dipakai renderer per frame).
    pub fn poll_exit(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Ambil grid akhir. Proses dimatikan kalau masih hidup.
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
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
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
}

impl Drop for LocalSession {
    fn drop(&mut self) {
        self.stop();
    }
}
