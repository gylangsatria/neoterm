//! M7 telnet (RFC 854 subset): option negotiation + IAC cleanup (`SGA`, `ECHO`, `TTYPE`, `NAWS`; rest gets `WONT`/`DONT`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

use crate::session::Session;
use crate::term::Screen;

const IAC: u8 = 255;
const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;

/// Parser state: data, or waiting for the next byte of a command.
#[derive(Clone, Copy, Default)]
enum Pending {
    #[default]
    Data,
    /// `IAC` read, waiting for the command code.
    Command,
    /// `WILL`/`WONT`/`DO`/`DONT` read, waiting for the option number.
    Option(u8),
    /// `IAC SB` read, waiting for the option number.
    SubOption,
    /// Inside an `IAC SB <option>` subnegotiation.
    Sub(u8),
    /// `IAC` read inside a subnegotiation.
    SubIac(u8),
    /// `TTYPE SEND` subnegotiation, answered with `IS <term>`.
    SubTtype,
}

/// Telnet decoder/negotiator: raw bytes -> (data for the engine, reply for the server).
#[derive(Default)]
pub struct Codec {
    pending: Pending,
    /// We said `WILL TTYPE`, so a `SB TTYPE SEND` deserves an answer.
    ttype_negotiating: bool,
}

impl Codec {
    /// Feedback from the peer; `term`/`size` feed the TTYPE and NAWS replies.
    pub fn feed(&mut self, input: &[u8], term: &str, size: (u16, u16)) -> (Vec<u8>, Vec<u8>) {
        let mut data = Vec::new();
        let mut reply = Vec::new();
        for &byte in input {
            self.pending = match std::mem::take(&mut self.pending) {
                Pending::Data if byte == IAC => Pending::Command,
                Pending::Data => {
                    data.push(byte);
                    Pending::Data
                }
                Pending::Command => match byte {
                    IAC => {
                        data.push(IAC);
                        Pending::Data
                    }
                    WILL | WONT | DO | DONT => Pending::Option(byte),
                    SB => Pending::SubOption,
                    _ => Pending::Data,
                },
                Pending::Option(command) => {
                    let mut ttype = self.ttype_negotiating;
                    negotiate(command, byte, &mut reply, &mut ttype, size);
                    self.ttype_negotiating = ttype;
                    Pending::Data
                }
                Pending::SubOption => Pending::Sub(byte),
                Pending::Sub(option) if byte == IAC => Pending::SubIac(option),
                Pending::Sub(OPT_TTYPE) if byte == TTYPE_SEND && self.ttype_negotiating => {
                    Pending::SubTtype
                }
                Pending::Sub(option) => Pending::Sub(option),
                Pending::SubIac(option) => match byte {
                    SE => Pending::Data,
                    TTYPE_SEND if option == OPT_TTYPE && self.ttype_negotiating => {
                        Pending::SubTtype
                    }
                    _ => Pending::Sub(option),
                },
                Pending::SubTtype => {
                    if byte == IAC {
                        reply.extend_from_slice(&[IAC, SB, OPT_TTYPE, TTYPE_IS]);
                        reply.extend_from_slice(term.as_bytes());
                        reply.extend_from_slice(&[IAC, SE]);
                        Pending::SubIac(OPT_TTYPE)
                    } else {
                        Pending::SubTtype
                    }
                }
            };
        }
        (data, reply)
    }
}

/// Answer one `IAC <command> <option>`; `reply` gets the bytes to send back.
fn negotiate(
    command: u8,
    option: u8,
    reply: &mut Vec<u8>,
    ttype_negotiating: &mut bool,
    size: (u16, u16),
) {
    match (command, option) {
        (DO, OPT_SGA) | (DO, OPT_TTYPE) => reply.extend_from_slice(&[IAC, WILL, option]),
        (DO, OPT_NAWS) => {
            reply.extend_from_slice(&[IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS]);
            // NAWS: 16-bit width + 16-bit height, with byte 255 escaped as a pair.
            for value in [size.0, size.1] {
                for byte in value.to_be_bytes() {
                    reply.push(byte);
                    if byte == IAC {
                        reply.push(IAC);
                    }
                }
            }
            reply.extend_from_slice(&[IAC, SE]);
        }
        (DO, _) => reply.extend_from_slice(&[IAC, WONT, option]),
        (WILL, OPT_ECHO) => reply.extend_from_slice(&[IAC, DO, OPT_ECHO]),
        (WILL, _) => reply.extend_from_slice(&[IAC, DONT, option]),
        _ => {}
    }
    if command == DO && option == OPT_TTYPE {
        *ttype_negotiating = true;
    }
}

/// Telnet session: reader thread -> `Screen`, mirroring `pty::LocalSession`.
pub struct TelnetSession {
    writer: Arc<Mutex<TcpStream>>,
    screen: Arc<Mutex<Screen>>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl TelnetSession {
    /// Connect to `host:port` and negotiate; `columns`/`rows` feed NAWS.
    pub fn connect(
        host: &str,
        port: u16,
        columns: u16,
        rows: u16,
        term: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let stream = TcpStream::connect((host, port))?;
        let screen = Arc::new(Mutex::new(Screen::new(
            columns as usize,
            rows as usize,
            10_000,
        )));
        let writer = Arc::new(Mutex::new(stream.try_clone()?));
        let sink = Arc::clone(&screen);
        let reply_to = Arc::clone(&writer);
        let term = term.to_owned();
        let mut codec = Codec::default();
        let mut input_stream = stream.try_clone()?;
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match input_stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let (data, reply) = codec.feed(&buffer[..n], &term, (columns, rows));
                        let engine = crate::session::feed(&sink, &data);
                        if !reply.is_empty() || !engine.is_empty() {
                            let mut writer = reply_to.lock().unwrap();
                            let _ = writer.write_all(&reply);
                            let _ = writer.write_all(&engine);
                            let _ = writer.flush();
                        }
                    }
                }
            }
        });
        Ok(Self {
            writer,
            screen,
            reader: Some(reader),
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(bytes)?;
        writer.flush()
    }

    pub fn resize(&mut self, columns: u16, rows: u16) {
        self.screen
            .lock()
            .unwrap()
            .resize(columns as usize, rows as usize);
    }

    pub fn screen(&self) -> Arc<Mutex<Screen>> {
        Arc::clone(&self.screen)
    }
}

impl Drop for TelnetSession {
    fn drop(&mut self) {
        let _ = self
            .writer
            .lock()
            .unwrap()
            .shutdown(std::net::Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Session for TelnetSession {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        TelnetSession::write(self, bytes)
    }

    fn resize(&mut self, columns: u16, rows: u16) -> Result<(), Box<dyn std::error::Error>> {
        TelnetSession::resize(self, columns, rows);
        Ok(())
    }

    fn screen(&self) -> Arc<Mutex<Screen>> {
        TelnetSession::screen(self)
    }

    fn poll_exit(&mut self) -> bool {
        self.reader
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_data_passes_through() {
        let (data, reply) = Codec::default().feed(b"ls -l\r\n", "xterm", (80, 24));
        assert_eq!(data, b"ls -l\r\n");
        assert!(reply.is_empty());
    }

    #[test]
    fn escaped_iac_becomes_one_byte() {
        let (data, reply) = Codec::default().feed(&[IAC, IAC, b'x'], "xterm", (80, 24));
        assert_eq!(data, [IAC, b'x']);
        assert!(reply.is_empty());
    }

    #[test]
    fn options_are_accepted_or_refused() {
        let mut codec = Codec::default();
        let (data, reply) = codec.feed(&[IAC, DO, OPT_SGA, IAC, DO, 99], "xterm", (80, 24));
        assert!(data.is_empty());
        assert_eq!(reply, [IAC, WILL, OPT_SGA, IAC, WONT, 99]);
        let (_, reply) = codec.feed(&[IAC, WILL, OPT_ECHO], "xterm", (80, 24));
        assert_eq!(reply, [IAC, DO, OPT_ECHO]);
    }

    #[test]
    fn naws_replies_with_window_size() {
        let (_, reply) = Codec::default().feed(&[IAC, DO, OPT_NAWS], "xterm", (132, 43));
        let expected = [
            IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 132, 0, 43, IAC, SE,
        ];
        assert_eq!(reply, expected);
    }

    #[test]
    fn term_type_is_answered_after_negotiation() {
        let mut codec = Codec::default();
        let (_, reply) = codec.feed(&[IAC, DO, OPT_TTYPE], "xterm-256color", (80, 24));
        assert_eq!(reply, [IAC, WILL, OPT_TTYPE]);
        let (_, reply) = codec.feed(
            &[IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE],
            "xterm-256color",
            (80, 24),
        );
        let mut expected = vec![IAC, SB, OPT_TTYPE, TTYPE_IS];
        expected.extend_from_slice(b"xterm-256color");
        expected.extend_from_slice(&[IAC, SE]);
        assert_eq!(reply, expected);
    }

    #[test]
    fn subnegotiation_payload_never_reaches_the_engine() {
        let (data, _) = Codec::default().feed(
            &[IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE, b'o', b'k'],
            "xterm",
            (80, 24),
        );
        assert_eq!(data, b"ok");
    }

    #[test]
    fn iac_split_across_reads_is_handled() {
        let mut codec = Codec::default();
        let (data, reply) = codec.feed(b"hi\xff", "xterm", (80, 24));
        assert_eq!(data, b"hi");
        assert!(reply.is_empty());
        // The continuation arrives in the next read: still one literal 255 byte.
        let (data, reply) = codec.feed(&[IAC, b'\n'], "xterm", (80, 24));
        assert_eq!(data, [IAC, b'\n']);
        assert!(reply.is_empty());
    }
}
