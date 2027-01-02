use crate::{
    clipboard::Content,
    profile::{Profile, VncTransport},
    viewer::{Input, Output, PasteQueue},
};
use anyhow::{bail, ensure, Context, Result};
use crate::egui::{Color32, ColorImage};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    sync::mpsc::Receiver,
    time::{interval, timeout, MissedTickBehavior},
};
use tokio_rustls::{
    client::TlsStream,
    rustls::{pki_types::ServerName, ClientConfig},
    TlsConnector,
};
use vnc::{PixelFormat, VncClient, VncConnector, VncEncoding, VncEvent, X11Event};
use zeroize::Zeroizing;

const RFB_38: &[u8; 12] = b"RFB 003.008\n";

#[derive(Clone, Copy)]
enum X509Auth {
    None = 260,
    Vnc = 261,
    Plain = 262,
}

async fn negotiate(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    auth: X509Auth,
) -> Result<()> {
    let mut banner = [0; 12];
    stream.read_exact(&mut banner).await?;
    ensure!(&banner == RFB_38, "VeNCrypt requires an RFB 3.8 server.");
    stream.write_all(RFB_38).await?;
    let count = stream.read_u8().await? as usize;
    let mut offered = [0; 255];
    stream.read_exact(&mut offered[..count]).await?;
    ensure!(
        offered[..count].contains(&19),
        "The VNC server did not offer VeNCrypt."
    );
    stream.write_u8(19).await?;
    ensure!(
        stream.read_u16().await? == 2,
        "The VNC server did not offer VeNCrypt 0.2."
    );
    stream.write_u16(2).await?;
    ensure!(
        stream.read_u8().await? == 0,
        "The server rejected VeNCrypt 0.2."
    );
    let count = stream.read_u8().await?;
    let mut found = false;
    for _ in 0..count {
        found |= stream.read_u32().await? == auth as u32;
    }
    ensure!(
        found,
        "The VNC server did not offer the requested X.509 sign-in method."
    );
    stream.write_u32(auth as u32).await?;
    ensure!(
        stream.read_u8().await? == 1,
        "The VNC server rejected the X.509 sign-in method."
    );
    Ok(())
}

async fn tls(stream: TcpStream, host: &str) -> Result<TlsStream<TcpStream>> {
    let name = ServerName::try_from(host.to_owned()).context("Invalid VNC certificate name.")?;
    let config = tokio::task::spawn_blocking(|| {
        let roots = crate::tls::roots();
        ensure!(
            !roots.is_empty(),
            "No trusted certificates are available for VNC."
        );
        anyhow::Ok(
            ClientConfig::builder_with_provider(Arc::new(
                crate::tls::provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    })
    .await??;
    TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .context("VNC TLS handshake failed.")
}

struct VeNCryptStream<S> {
    stream: S,
    preface: io::Cursor<[u8; 14]>,
    suppress: usize,
}

impl<S> VeNCryptStream<S> {
    fn new(stream: S, auth: X509Auth) -> Self {
        let mut preface = *b"RFB 003.008\n\x01\x01";
        if matches!(auth, X509Auth::Vnc) {
            preface[13] = 2;
        }
        Self {
            stream,
            preface: io::Cursor::new(preface),
            suppress: RFB_38.len() + 1,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for VeNCryptStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.preface.position() < 14 {
            Pin::new(&mut self.preface).poll_read(cx, buf)
        } else {
            Pin::new(&mut self.stream).poll_read(cx, buf)
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for VeNCryptStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.suppress != 0 {
            let count = self.suppress.min(buf.len());
            self.suppress -= count;
            Poll::Ready(Ok(count))
        } else {
            Pin::new(&mut self.stream).poll_write(cx, buf)
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

async fn client(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + Sync + 'static,
    password: Zeroizing<String>,
) -> Result<VncClient> {
    Ok(VncConnector::new(stream)
        .set_auth_method(async move { Ok(password.to_string()) })
        .allow_shared(true)
        .set_pixel_format(PixelFormat::rgba())
        .add_encoding(VncEncoding::Zrle)
        .add_encoding(VncEncoding::Raw)
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .build()?
        .try_start()
        .await.context("VNC · RFB handshake")?
        .finish().context("VNC · RFB session")?)
}

async fn type_text(vnc: &VncClient, text: &str) -> Result<()> {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let symbol = match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                0xff0d
            }
            '\n' => 0xff0d,
            '\t' => 0xff09,
            ch if ch.is_control() => continue,
            ch if u32::from(ch) <= 255 => u32::from(ch),
            ch => 0x01000000 | u32::from(ch),
        };
        for down in [true, false] {
            vnc.input(X11Event::KeyEvent((symbol, down).into())).await?;
        }
    }
    Ok(())
}

pub async fn run(
    p: Profile,
    password: Zeroizing<String>,
    mut input: Receiver<Input>,
    out: Output,
) -> Result<()> {
    let started = std::time::Instant::now();
    let step = |status: &str, detail: &str| {
        out.progress(status, format!("+{} ms  {detail}  {}", started.elapsed().as_millis(), crate::language::text(status)));
    };
    let vnc = timeout(Duration::from_secs(30), async {
        let mut stream = if let Some((port, token)) = &p.vpn_relay {
            step("Connecting to the server through VPN…", "TCP → VPN relay");
            let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, *port)).await.context("VNC · VPN relay")?;
            stream.write_all(token.as_bytes()).await.context("VNC · VPN relay authentication")?;
            stream
        } else {
            step("Opening a TCP connection to the server…", "TCP");
            TcpStream::connect((p.host.as_str(), p.port)).await.with_context(|| format!("VNC · TCP :{}", p.port))?
        };
        match p.vnc_transport {
            VncTransport::Unencrypted => {
                step("Starting the VNC session…", "RFB");
                client(stream, password).await
            }
            VncTransport::Tls => {
                step("Negotiating TLS…", "TLS");
                let stream = tls(stream, &p.host).await?;
                step("Starting the VNC session…", "TLS OK → RFB");
                client(stream, password).await
            }
            VncTransport::VeNCrypt => {
                let auth = if !p.user.is_empty() {
                    X509Auth::Plain
                } else if !password.is_empty() {
                    X509Auth::Vnc
                } else {
                    X509Auth::None
                };
                step("Starting the VNC session…", "VeNCrypt");
                negotiate(&mut stream, auth).await.context("VNC · VeNCrypt")?;
                step("Negotiating TLS…", "VeNCrypt → TLS");
                let mut stream = tls(stream, &p.host).await?;
                step("Starting the VNC session…", "TLS OK → RFB");
                if matches!(auth, X509Auth::Plain) {
                    stream.write_u32(p.user.len().try_into()?).await?;
                    stream.write_u32(password.len().try_into()?).await?;
                    stream.write_all(p.user.as_bytes()).await?;
                    stream.write_all(password.as_bytes()).await?;
                }
                client(VeNCryptStream::new(stream, auth), password).await
            }
        }
    })
    .await.context("VNC · timeout (30 s)")??;
    out.connected(format!("+{} ms  RFB OK", started.elapsed().as_millis()));
    let mut image = ColorImage::new([1, 1], Color32::BLACK);
    let mut buttons = 0u8;
    let mut dirty = false;
    let mut paste = PasteQueue::default();
    let mut tick = interval(Duration::from_millis(33));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            msg=vnc.recv_event()=>match msg?{
                VncEvent::SetResolution(s)=>{
                    let size=[s.width as usize,s.height as usize];
                    ensure!(size[0]*size[1]>0 && size[0]*size[1]<=16_777_216,"Invalid framebuffer dimensions");
                    image=ColorImage::new(size,Color32::BLACK);dirty=true;
                }
                VncEvent::RawImage(r,pixels)=>{
                    let (x,y,w,h)=(r.x as usize,r.y as usize,r.width as usize,r.height as usize);
                    ensure!(x+w<=image.size[0] && y+h<=image.size[1] && pixels.len()==w*h*4,"Invalid framebuffer update");
                    for row in 0..h {
                        let start=(y+row)*image.size[0]+x;
                        for (dst,src) in image.pixels[start..start+w].iter_mut().zip(pixels[row*w*4..(row+1)*w*4].chunks_exact(4)) {
                            *dst=Color32::from_rgb(src[0],src[1],src[2]);
                        }
                    }
                    dirty=true;
                }
                VncEvent::Text(s) if p.clipboard && s.len() <= 1024 * 1024=>out.clipboard(Content::Text(s)),
                VncEvent::Error(s)=>bail!("{s}"),
                _=>{}
            },
            _=tick.tick()=>{
                if let Some(key) = paste.next_key() {
                    type_text(&vnc, key).await?;
                }
                if dirty{out.frame(image.clone());dirty=false;}
                vnc.input(X11Event::Refresh).await?;
            }
            msg=input.recv()=>{
                match msg{
                    None=>break,
                    Some(Input::Pointer{x,y,button,down,wheel})=>{
                        if down{buttons|=button;}else{buttons&=!button;}
                        if wheel!=0{vnc.input(X11Event::PointerEvent((x,y,buttons | if wheel>0{8}else{16}).into())).await?;}
                        vnc.input(X11Event::PointerEvent((x,y,buttons).into())).await?;
                    }
                    Some(Input::Key{symbol,down,..}) if symbol!=0=>vnc.input(X11Event::KeyEvent((symbol,down).into())).await?,
                    Some(Input::Clipboard(Content::Text(s))) if p.clipboard=>vnc.input(X11Event::CopyText(s)).await?,
                    Some(Input::Text(s))=>type_text(&vnc,&s).await?,
                    Some(Input::PasteText(s))=>paste.push(s),
                    _=>{}
                }
            }
        }
    }
    vnc.close().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn selects_x509_vnc_when_plaintext_is_offered() -> Result<()> {
        let (mut viewer, mut server) = duplex(64);
        let remote = async {
            server.write_all(RFB_38).await?;
            let mut banner = [0; 12];
            server.read_exact(&mut banner).await?;
            assert_eq!(&banner, RFB_38);
            server.write_all(&[2, 2, 19, 0, 2]).await?;
            assert_eq!(server.read_u8().await?, 19);
            assert_eq!(server.read_u16().await?, 2);
            server.write_all(&[0, 3]).await?;
            for subtype in [256, 258, 261] {
                server.write_u32(subtype).await?;
            }
            assert_eq!(server.read_u32().await?, 261);
            server.write_u8(1).await
        };
        let (viewer, remote) = tokio::join!(negotiate(&mut viewer, X509Auth::Vnc), remote);
        viewer?;
        remote?;
        Ok(())
    }

    #[tokio::test]
    async fn refuses_vencrypt_without_the_requested_x509_method() -> Result<()> {
        let (mut viewer, mut server) = duplex(64);
        server.write_all(RFB_38).await?;
        server.write_all(&[1, 19, 0, 2, 0, 2]).await?;
        server.write_u32(258).await?;
        server.write_u32(260).await?;
        assert!(negotiate(&mut viewer, X509Auth::Vnc).await.is_err());
        drop(viewer);
        let mut sent = Vec::new();
        server.read_to_end(&mut sent).await?;
        assert_eq!(&sent[12..], &[19, 0, 2]);
        Ok(())
    }

    #[tokio::test]
    async fn x509_preface_stays_off_the_wire() -> Result<()> {
        let (viewer, mut server) = duplex(64);
        let mut viewer = VeNCryptStream::new(viewer, X509Auth::Vnc);
        server.write_all(&[42; 16]).await?;
        let mut banner = [0; 12];
        viewer.read_exact(&mut banner).await?;
        assert_eq!(&banner, RFB_38);
        viewer.write_all(RFB_38).await?;
        assert_eq!(viewer.read_u16().await?, 0x0102);
        viewer.write_u8(2).await?;
        let mut challenge = [0; 16];
        viewer.read_exact(&mut challenge).await?;
        assert_eq!(challenge, [42; 16]);
        viewer.write_all(&[17; 16]).await?;
        let mut sent = [0; 16];
        server.read_exact(&mut sent).await?;
        assert_eq!(sent, [17; 16]);
        Ok(())
    }
}
