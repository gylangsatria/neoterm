//! M7: telnet end to end with a mock server (no `telnetd`, no GUI).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use neoterm::telnet::TelnetSession;

/// Mock server: request NAWS, send a greeting, then record the client reply.
fn mock_server() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // `IAC DO NAWS` + `IAC DO TTYPE` + plain text (with IAC IAC = literal 255).
        stream
            .write_all(&[
                255, 253, 31, 255, 253, 24, b'h', b'i', 255, 255, b'\r', b'\n',
            ])
            .unwrap();
        stream.flush().unwrap();
        let mut buffer = [0u8; 256];
        let mut seen = Vec::new();
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        while let Ok(n) = stream.read(&mut buffer) {
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buffer[..n]);
            if seen.windows(3).any(|w| w == [255, 250, 31]) {
                break;
            }
        }
        let _ = tx.send(seen);
    });
    (port, rx)
}

#[test]
fn session_negotiates_and_renders_the_peer_output() {
    let (port, replies) = mock_server();
    let session = TelnetSession::connect("127.0.0.1", port, 100, 30, "xterm-256color").unwrap();

    // Wait for the greeting to show up in the grid + NAWS to be sent.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if session.screen().lock().unwrap().dump().contains("hi") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let dump = session.screen().lock().unwrap().dump();
    assert!(dump.contains("hi"), "dump:\n{dump}");

    let seen = replies.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        seen.windows(3).any(|w| w == [255, 251, 31]),
        "WILL NAWS tidak dikirim: {seen:?}"
    );
    assert!(
        seen.windows(3).any(|w| w == [255, 251, 24]),
        "WILL TTYPE tidak dikirim: {seen:?}"
    );
    // NAWS payload: 0,100,0,30 (width then height).
    assert_eq!(
        seen.windows(4)
            .find(|w| w[..2] == [0, 100])
            .map(|w| w.to_vec()),
        Some(vec![0, 100, 0, 30])
    );
}

#[test]
fn cli_reports_a_connection_error_instead_of_hanging() {
    // Port 1 is almost certainly closed: `--telnet` must fail fast with a message.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--telnet", "127.0.0.1:1", "--dump", "--timeout", "200"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("neoterm:"));
}
