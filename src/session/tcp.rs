use super::{channels, Input, Session, SessionEvent};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Telnet {
    state: u8,
    echo: bool,
    cr: bool,
    width: u16,
    height: u16,
    naws: bool,
}
impl Telnet {
    fn size(&self, reply: &mut Vec<u8>) {
        reply.extend([255, 250, 31]);
        for byte in self.width.to_be_bytes().into_iter().chain(self.height.to_be_bytes()) {
            reply.push(byte);
            if byte == 255 {
                reply.push(byte)
            }
        }
        reply.extend([255, 240]);
    }
    fn receive(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut reply) = (Vec::new(), Vec::new());
        for &b in bytes {
            self.state = match self.state {
                0 if b == 255 => 255,
                0 => {
                    if !self.cr || b != 0 {
                        text.push(b)
                    }
                    self.cr = b == 13;
                    0
                }
                255 if b == 255 => {
                    text.push(255);
                    0
                }
                255 if (250..=254).contains(&b) => b,
                251 => {
                    if b == 1 {
                        self.echo = true
                    }
                    reply.extend([255, if matches!(b, 1 | 3) { 253 } else { 254 }, b]);
                    0
                }
                252 => {
                    if b == 1 {
                        self.echo = false
                    }
                    0
                }
                253 => {
                    reply.extend([255, if matches!(b, 3 | 24 | 31) { 251 } else { 252 }, b]);
                    if b == 31 {
                        self.naws = true;
                        self.size(&mut reply)
                    }
                    0
                }
                254 => {
                    if b == 31 {
                        self.naws = false
                    }
                    0
                }
                250 if b == 24 => 1,
                250 => 2,
                1 if b == 1 => {
                    reply.extend([255, 250, 24, 0]);
                    reply.extend(b"xterm-256color");
                    reply.extend([255, 240]);
                    2
                }
                1 | 2 => {
                    if b == 255 {
                        3
                    } else {
                        2
                    }
                }
                3 if b != 240 => 2,
                _ => 0,
            };
        }
        (text, reply)
    }
}
pub fn tcp(host: String, port: u16, telnet: bool, vpn: Option<uuid::Uuid>) -> Session {
    let (_, mut input, tx, session) = channels();
    std::thread::spawn(move || {
        let result=tokio::runtime::Builder::new_current_thread().enable_all().build().and_then(|rt|rt.block_on(async{
            #[cfg(not(target_os = "android"))]
            let lease = match vpn {
                Some(id) => Some(crate::vpn::acquire_logged(id, |step| {
                    let _ = tx.send(SessionEvent::Output(format!("{}\r\n", step.line).into_bytes()));
                }).await.map_err(std::io::Error::other)?),
                None => None,
            };
            #[cfg(target_os = "android")]
            if vpn.is_some() {
                return Err(std::io::Error::other(crate::language::text("This host requires a desktop VPN tunnel.")));
            }
            let mut socket = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                #[cfg(not(target_os = "android"))]
                if let Some(lease) = &lease {
                    return Ok(Box::new(lease.connect(&host, port).await?) as Box<dyn super::route::Transport>);
                }
                Ok::<Box<dyn super::route::Transport>,std::io::Error>(Box::new(tokio::net::TcpStream::connect((host.as_str(),port)).await?))
            }).await??;
            let _=tx.send(SessionEvent::Login(crate::login::LoginEvent::Stage(crate::login::Stage::Ready)));

            let mut buf=[0;16384];
            let mut tn=Telnet{width:80,height:24,..Default::default()};
            let mut events=tx.0.clone();
            loop {
                tokio::select!{
                    n=socket.read(&mut buf)=>{
                        let n=n?; if n==0{break}
                        let text=if telnet {let (text,reply)=tn.receive(&buf[..n]);socket.write_all(&reply).await?;text}else{buf[..n].to_vec()};
                        if !text.is_empty() && events.send(SessionEvent::Output(text)).await.is_err(){break}
                    }
                    message=input.next()=>match message{
                        Some(Input::Data{bytes,..})=>{
                            if telnet{
                                let mut wire=Vec::new();
                                for b in bytes {wire.push(b);if b==255{wire.push(b)}else if b==13{wire.push(10)}}
                                socket.write_all(&wire).await?;
                            }else{socket.write_all(&bytes).await?}
                        }
                        Some(Input::Resize(w,h)) if telnet=>{tn.width=w;tn.height=h;if tn.naws{let mut reply=Vec::new();tn.size(&mut reply);socket.write_all(&reply).await?}}
                        None|Some(Input::Close)=>break,
                        _=>{}
                    }
                }
            }
            Ok(())
        }));
        if let Err(e) = result {
            let _ = tx.send(SessionEvent::Output(format!("Connection error: {e}\r\n").into_bytes()));
        }
        let _ = tx.send(SessionEvent::Closed(None));
    });
    session
}
