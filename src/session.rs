//! One terminal session for the GUI (`pty::LocalSession`, `ssh::SshSession`) plus the M3 model.

pub mod store;

use std::sync::{Arc, Mutex};

use crate::term::Screen;

pub trait Session: Send {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()>;

    fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>>;

    fn screen(&self) -> Arc<Mutex<Screen>>;

    fn poll_exit(&mut self) -> bool;

    /// Re-open dropped transports (SSH); the default is a no-op for PTY/telnet.
    fn reconnect(&mut self, _columns: u16, _rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        Ok(())
    }

    /// Working directory, when the transport can report one without OSC 7 (local PTY via `/proc`).
    fn cwd(&self) -> Option<String> {
        None
    }

    /// Host behind a remote session, for the statusbar sysmon; `None` = local.
    fn sysmon_peer(&self) -> Option<String> {
        None
    }

    /// Start a worker sampling `/proc` on the remote end; `false` = unsupported.
    fn spawn_sysmon(&self, sender: std::sync::mpsc::Sender<String>) -> bool {
        let _ = sender;
        false
    }
}

/// Feed bytes into the grid and return the engine's reply for the peer.
pub fn feed(screen: &Mutex<Screen>, bytes: &[u8]) -> Vec<u8> {
    let mut screen = screen.lock().unwrap();
    screen.feed(bytes);
    screen.events().take_replies()
}
