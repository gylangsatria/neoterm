//! Antarmuka satu sesi terminal, dipakai renderer GUI.
//!
//! Implementasi: `pty::LocalSession` (shell lokal) dan `ssh::SshSession`.
//! Semua impl menulis ke `Screen` yang sama dan menjawab query engine (DA/DSR)
//! ke sisi seberang.

use std::sync::{Arc, Mutex};

use crate::term::Screen;

pub trait Session: Send {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()>;

    fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>>;

    fn screen(&self) -> Arc<Mutex<Screen>>;

    fn poll_exit(&mut self) -> bool;
}

/// Masukkan byte ke grid, kembalikan balasan engine untuk sisi seberang.
pub fn feed(screen: &Mutex<Screen>, bytes: &[u8]) -> Vec<u8> {
    let mut screen = screen.lock().unwrap();
    screen.feed(bytes);
    screen.events().take_replies()
}
