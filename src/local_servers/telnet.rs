use super::password_matches;
use crate::session::{server_shell, Session, SessionEvent};
use anyhow::{anyhow, Result};
use futures::StreamExt;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const NAWS: u8 = 31;

enum State {
    Data,
    Command,
    Option(u8),
    Suboption,
    Window([u8; 4], usize),
    Ignore,
}

struct Input {
    state: State,
    escaped: bool,
    cr: bool,
    size: (u16, u16),
}

impl Input {
    async fn read(
        &mut self,
        stream: &mut BufReader<TcpStream>,
        shell: Option<&Session>,
    ) -> Result<u8> {
        loop {
            let byte = stream.read_u8().await?;
            match &mut self.state {
                State::Data => {
                    if byte == IAC {
                        self.state = State::Command;
                    } else if let Some(byte) = self.character(byte) {
                        return Ok(byte);
                    }
                }
                State::Command => {
                    self.state = match byte {
                        IAC => {
                            self.state = State::Data;
                            if let Some(byte) = self.character(IAC) {
                                return Ok(byte);
                            }
                            State::Data
                        }
                        DO | DONT | WILL | WONT => State::Option(byte),
                        SB => State::Suboption,
                        _ => State::Data,
                    };
                }
                State::Option(command) => {
                    let reply = match *command {
                        DO if !matches!(byte, ECHO | SGA) => Some(WONT),
                        WILL if byte != NAWS => Some(DONT),
                        _ => None,
                    };
                    if let Some(reply) = reply {
                        stream.get_mut().write_all(&[IAC, reply, byte]).await?;
                    }
                    self.state = State::Data;
                }
                State::Suboption => {
                    self.state = if byte == NAWS {
                        State::Window([0; 4], 0)
                    } else {
                        State::Ignore
                    };
                }
                State::Window(bytes, len) => {
                    if self.escaped && byte == SE {
                        if *len == 4 {
                            let cols = u16::from_be_bytes([bytes[0], bytes[1]]).clamp(1, 1000);
                            let rows = u16::from_be_bytes([bytes[2], bytes[3]]).clamp(1, 1000);
                            self.size = (cols, rows);
                            if let Some(shell) = shell {
                                shell.resize(cols, rows);
                            }
                        }
                        self.state = State::Data;
                        self.escaped = false;
                    } else if !self.escaped && byte == IAC {
                        self.escaped = true;
                    } else if *len < 4 && (!self.escaped || byte == IAC) {
                        bytes[*len] = byte;
                        *len += 1;
                        self.escaped = false;
                    } else {
                        self.state = State::Ignore;
                        self.escaped = false;
                    }
                }
                State::Ignore => {
                    if self.escaped && byte == SE {
                        self.state = State::Data;
                    }
                    self.escaped = byte == IAC && !self.escaped;
                }
            }
        }
    }

    fn character(&mut self, byte: u8) -> Option<u8> {
        let cr = std::mem::replace(&mut self.cr, byte == b'\r');
        if cr && matches!(byte, b'\n' | 0) {
            None
        } else {
            Some(byte)
        }
    }
}

pub(super) async fn session(stream: TcpStream, password: &str) -> Result<()> {
    let mut stream = BufReader::new(stream);
    let mut input = Input {
        state: State::Data,
        escaped: false,
        cr: false,
        size: (80, 24),
    };
    let accepted = timeout(Duration::from_secs(30), async {
        stream
            .get_mut()
            .write_all(&[IAC, WILL, ECHO, IAC, WILL, SGA, IAC, DO, NAWS])
            .await?;
        stream
            .get_mut()
            .write_all(b"Termian Telnet\r\nPassword: ")
            .await?;
        let mut supplied = Zeroizing::new(Vec::new());
        loop {
            match input.read(&mut stream, None).await? {
                b'\r' | b'\n' => {
                    return Ok::<_, anyhow::Error>(password_matches(password, &supplied))
                }
                8 | 127 => {
                    if let Some(last) = supplied.last_mut() {
                        *last = 0;
                    }
                    supplied.pop();
                }
                c if c.is_ascii_graphic() && supplied.len() < 128 => supplied.push(c),
                _ => return Ok(false),
            }
        }
    })
    .await??;

    if !accepted {
        sleep(Duration::from_secs(1)).await;
        stream
            .get_mut()
            .write_all(b"\r\nAccess denied.\r\n")
            .await?;
        return Ok(());
    }

    let (cols, rows) = input.size;
    let mut shell = server_shell(cols, rows).map_err(|error| anyhow!(error))?;
    let mut events = shell.take_events().unwrap();
    stream.get_mut().write_all(b"\r\n").await?;
    loop {
        tokio::select! {
            byte = input.read(&mut stream, Some(&shell)) => shell.write_raw(vec![byte?]),
            event = events.next() => match event {
                Some(SessionEvent::Output(data)) => {
                    let mut escaped = Vec::with_capacity(data.len());
                    for byte in data {
                        escaped.push(byte);
                        if byte == IAC {
                            escaped.push(IAC);
                        }
                    }
                    timeout(Duration::from_secs(60), stream.get_mut().write_all(&escaped)).await??;
                }
                Some(SessionEvent::Closed(_)) | None => break,
                _ => {}
            }
        }
    }
    Ok(())
}
