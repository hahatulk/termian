use anyhow::{ensure, Context, Result};
use des::{
    cipher::{BlockCipherEncrypt, KeyInit},
    Des,
};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
mod control;

pub(super) fn check_control_permission() -> Result<()> {
    #[cfg(target_os = "macos")]
    return control::check_permission();
    #[cfg(not(target_os = "macos"))]
    anyhow::bail!("VNC desktop control is available on macOS only.");
}

const FORMAT: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
fn validate(f: &[u8; 16]) -> Result<()> {
    ensure!(
        matches!(f[0], 8 | 16 | 32) && f[1] > 0 && f[1] <= f[0] && f[2] <= 1 && f[3] == 1,
        "Unsupported pixel format."
    );
    let mut mask = 0u64;
    for i in 0..3 {
        let max = u64::from(u16::from_be_bytes([f[4 + i * 2], f[5 + i * 2]]));
        let shift = f[10 + i];
        ensure!(
            max > 0 && (max + 1).is_power_of_two() && shift < f[0],
            "Invalid pixel format."
        );
        let bits = max << shift;
        ensure!(
            bits < (1u64 << f[0]) && mask & bits == 0,
            "Invalid colour masks."
        );
        mask |= bits;
    }
    Ok(())
}
async fn auth(stream: &mut TcpStream, pw: &str) -> Result<()> {
    stream.write_all(b"RFB 003.008\n").await?;
    let mut version = [0; 12];
    stream.read_exact(&mut version).await?;
    ensure!(&version == b"RFB 003.008\n", "RFB 3.8 required.");
    stream.write_all(&[1, 2]).await?;
    ensure!(stream.read_u8().await? == 2, "Authentication required.");
    let mut challenge = [0; 16];
    getrandom::getrandom(&mut challenge)
        .map_err(|_| anyhow::anyhow!("Random source unavailable."))?;
    stream.write_all(&challenge).await?;
    let key = Zeroizing::new(<[u8; 8]>::try_from(pw.as_bytes())?.map(u8::reverse_bits));
    let des = Des::new_from_slice(key.as_ref()).map_err(|_| anyhow::anyhow!("Invalid VNC key."))?;
    for bytes in challenge.chunks_exact_mut(8) {
        let mut block = des::cipher::Block::<Des>::default();
        block.copy_from_slice(bytes);
        des.encrypt_block(&mut block);
        bytes.copy_from_slice(&block);
    }
    let mut response = [0; 16];
    stream.read_exact(&mut response).await?;
    if !bool::from(response.ct_eq(&challenge)) {
        stream.write_u32(1).await?;
        stream.write_u32(13).await?;
        stream.write_all(b"Access denied").await?;
        anyhow::bail!("Authentication failed.");
    }
    stream.write_u32(0).await?;
    stream.read_u8().await?;
    Ok(())
}
pub(super) fn display_id(selected: Option<u32>) -> Result<u32> {
    let displays = screenshots::Screen::all()?;
    displays
        .iter()
        .map(|screen| &screen.display_info)
        .find(|d| selected.map_or(d.is_primary, |id| id == d.id))
        .map(|d| d.id)
        .context(crate::language::text("Selected display is unavailable."))
}

fn capture(display: u32) -> Result<(u16, u16, Vec<u8>)> {
    let screen = screenshots::Screen::all()?
        .into_iter()
        .find(|s| s.display_info.id == display)
        .context(crate::language::text("Selected display is unavailable."))?;
    let img = screen.capture()?;
    ensure!(
        u64::from(img.width()) * u64::from(img.height()) <= 16_777_216,
        "Display exceeds capture limit."
    );
    Ok((
        img.width().try_into()?,
        img.height().try_into()?,
        img.into_raw(),
    ))
}
pub async fn session(mut stream: TcpStream, pw: &str, display: u32, control: bool) -> Result<()> {
    timeout(Duration::from_secs(12), auth(&mut stream, pw)).await??;
    let (width, height, _) = tokio::task::spawn_blocking(move || capture(display)).await??;
    stream.write_u16(width).await?;
    stream.write_u16(height).await?;
    stream.write_all(&FORMAT).await?;
    let name = b"Termian display";
    stream.write_u32(name.len() as u32).await?;
    stream.write_all(name).await?;
    if control {
        check_control_permission()?;
    }
    #[cfg(target_os = "macos")]
    let mut control = control.then(|| control::Controller::new(display, width, height));
    let mut f = FORMAT;
    loop {
        let op = timeout(Duration::from_secs(120), stream.read_u8()).await??;
        timeout(Duration::from_secs(20), async {
            match op {
                0 => {
                    let mut pad = [0; 3];
                    stream.read_exact(&mut pad).await?;
                    stream.read_exact(&mut f).await?;
                    validate(&f)?;
                }
                2 => {
                    stream.read_u8().await?;
                    let n = stream.read_u16().await?;
                    ensure!(n <= 256, "Too many encodings.");
                    for _ in 0..n {
                        stream.read_i32().await?;
                    }
                }
                3 => {
                    stream.read_u8().await?;
                    let x = stream.read_u16().await?;
                    let y = stream.read_u16().await?;
                    let w = stream.read_u16().await?.min(width.saturating_sub(x));
                    let h = stream.read_u16().await?.min(height.saturating_sub(y));
                    if w == 0 || h == 0 {
                        stream.write_all(&[0; 4]).await?;
                        return Ok(());
                    }
                    let (now_w, now_h, pixels) =
                        tokio::task::spawn_blocking(move || capture(display)).await??;
                    ensure!((width, height) == (now_w, now_h), "Display changed.");
                    let mut frame = vec![0, 0, 0, 1];
                    for field in [x, y, w, h] {
                        frame.extend(field.to_be_bytes());
                    }
                    frame.extend([0; 4]);
                    for row in y..y + h {
                        let start = (usize::from(row) * usize::from(width) + usize::from(x)) * 4;
                        for p in pixels[start..start + usize::from(w) * 4].chunks_exact(4) {
                            let mut value = 0u32;
                            for i in 0..3 {
                                let max =
                                    u32::from(u16::from_be_bytes([f[4 + 2 * i], f[5 + 2 * i]]));
                                value |= (u32::from(p[i]) * max / 255) << f[10 + i];
                            }
                            let n = usize::from(f[0] / 8);
                            if f[2] == 0 {
                                frame.extend_from_slice(&value.to_le_bytes()[..n]);
                            } else {
                                frame.extend_from_slice(&value.to_be_bytes()[4 - n..]);
                            }
                        }
                    }
                    stream.write_all(&frame).await?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                4 | 5 => {
                    let mut data = [0; 7];
                    let n = if op == 4 { 7 } else { 5 };
                    stream.read_exact(&mut data[..n]).await?;
                    #[cfg(target_os = "macos")]
                    if let Some(control) = &mut control {
                        if op == 4 {
                            control.key(u32::from_be_bytes(data[3..].try_into()?), data[0] != 0)?;
                        } else {
                            control.pointer(
                                u16::from_be_bytes(data[1..3].try_into()?),
                                u16::from_be_bytes(data[3..5].try_into()?),
                                data[0],
                            )?;
                        }
                    }
                }
                6 => {
                    let mut pad = [0; 3];
                    stream.read_exact(&mut pad).await?;
                    let n = stream.read_u32().await?;
                    ensure!(n <= 65536, "Clipboard message too large.");
                    let mut ignored = vec![0; n as usize];
                    stream.read_exact(&mut ignored).await?;
                }
                _ => anyhow::bail!("Unsupported RFB message."),
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
}
