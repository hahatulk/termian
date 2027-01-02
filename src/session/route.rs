use std::io;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshRoute {
    pub jumps: String,
    pub proxy: String,
    pub identity_files: Vec<String>,
}

impl SshRoute {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

pub(super) trait Transport: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Transport for T {}

pub(crate) fn endpoint(value: &str, default_port: u16) -> Option<(&str, u16)> {
    let (host, port) = if let Some(value) = value.strip_prefix('[') {
        let (host, remainder) = value.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        (
            host,
            if remainder.is_empty() {
                default_port
            } else {
                remainder.strip_prefix(':')?.parse().ok()?
            },
        )
    } else if value.parse::<std::net::Ipv6Addr>().is_ok() {
        (value, default_port)
    } else if let Some((host, port)) = value.split_once(':') {
        (host, port.parse().ok()?)
    } else {
        (value, default_port)
    };
    (port > 0 && valid_hostname(host)).then_some((host, port))
}

pub(crate) fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && (host.parse::<IpAddr>().is_ok()
            || host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_')))
}

pub(crate) fn valid_username(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user.chars().all(|c| {
            !c.is_control() && !c.is_whitespace() && !matches!(c, '@' | ',' | '%' | '[' | ']')
        })
}

pub(crate) fn jump(value: &str) -> Option<(Option<&str>, &str, u16)> {
    let (user, address) = if let Some((user, address)) = value.rsplit_once('@') {
        if !valid_username(user) {
            return None;
        }
        (Some(user), address)
    } else {
        (None, value)
    };
    let (host, port) = endpoint(address, 22)?;
    Some((user, host, port))
}

pub(crate) const MAX_JUMPS: usize = 8;

pub(crate) fn authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn rejected(reason: &'static str) -> io::Error {
    io::Error::other(reason)
}

pub(super) async fn proxy_connect(proxy: &str, host: &str, port: u16) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect(proxy_address(proxy)?).await?;
    negotiate_proxy(&mut stream, proxy, host, port).await?;
    Ok(stream)
}

pub(super) fn proxy_address(proxy: &str) -> io::Result<(&str, u16)> {
    let (scheme, address) = proxy
        .split_once("://")
        .ok_or_else(|| rejected("Use http://host:port or socks5://host:port for the SSH proxy."))?;
    let default_port = match scheme {
        "http" => 8080,
        "socks5" => 1080,
        _ => {
            return Err(rejected(
                "Use http://host:port or socks5://host:port for the SSH proxy.",
            ))
        }
    };
    endpoint(address, default_port).ok_or_else(|| rejected("Invalid SSH proxy address."))
}

pub(super) async fn negotiate_proxy(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    proxy: &str,
    host: &str,
    port: u16,
) -> io::Result<()> {
    if !valid_hostname(host) || port == 0 {
        return Err(rejected("Invalid SSH destination."));
    }
    if proxy.starts_with("http://") {
        http_connect(stream, host, port).await
    } else {
        socks_connect(stream, host, port).await
    }
}

async fn http_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    host: &str,
    port: u16,
) -> io::Result<()> {
    let destination = authority(host, port);
    stream
        .write_all(
            format!("CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\n\r\n").as_bytes(),
        )
        .await?;
    let mut headers = Vec::new();
    while headers.len() < 16384 {
        headers.push(stream.read_u8().await?);
        if headers.ends_with(b"\r\n\r\n") {
            let status = headers.split(|&b| b == b'\n').next().unwrap_or_default();
            let status = std::str::from_utf8(status).unwrap_or_default();
            let mut fields = status.split_ascii_whitespace();
            if matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1"))
                && matches!(fields.next(), Some(code) if code.len() == 3 && code.parse::<u16>().is_ok_and(|code| (200..300).contains(&code)))
            {
                return Ok(());
            }
            return Err(rejected("HTTP proxy refused the SSH tunnel."));
        }
    }
    Err(rejected("HTTP proxy response headers exceed 16 KiB."))
}

async fn socks_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    host: &str,
    port: u16,
) -> io::Result<()> {
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0; 2];
    stream.read_exact(&mut method).await?;
    if method != [5, 0] {
        return Err(rejected(
            "SOCKS5 proxy did not accept unauthenticated connections.",
        ));
    }
    let mut request = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            let size = u8::try_from(host.len())
                .map_err(|_| rejected("SOCKS5 destination is too long."))?;
            request.extend_from_slice(&[3, size]);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    if reply[..3] != [5, 0, 0] {
        return Err(rejected("SOCKS5 proxy refused the SSH tunnel."));
    }
    let len = match reply[3] {
        1 => 4,
        3 => stream.read_u8().await? as usize,
        4 => 16,
        _ => return Err(rejected("Invalid SOCKS5 address type.")),
    };
    stream.read_exact(&mut [0; 257][..len + 2]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_connect_preserves_ssh_identification() {
        let (mut client, mut proxy) = tokio::io::duplex(128);
        let (connected, ()) = tokio::join!(
            async {
                http_connect(&mut client, "::1", 2222).await.unwrap();
                client.read_u8().await.unwrap()
            },
            async {
                let expected = b"CONNECT [::1]:2222 HTTP/1.1\r\nHost: [::1]:2222\r\n\r\n";
                let mut request = vec![0; expected.len()];
                proxy.read_exact(&mut request).await.unwrap();
                assert_eq!(request, expected);
                proxy
                    .write_all(b"HTTP/1.1 200 OK\r\n\r\nSSH-2.0")
                    .await
                    .unwrap();
            }
        );
        assert_eq!(connected, b'S');
    }

    #[tokio::test]
    async fn socks_connect_sends_remote_hostname_and_preserves_ssh_identification() {
        let (mut client, mut proxy) = tokio::io::duplex(128);
        let (connected, ()) = tokio::join!(
            async {
                socks_connect(&mut client, "test.invalid", 22)
                    .await
                    .unwrap();
                client.read_u8().await.unwrap()
            },
            async {
                let mut hello = [0; 3];
                proxy.read_exact(&mut hello).await.unwrap();
                assert_eq!(hello, [5, 1, 0]);
                proxy.write_all(&[5, 0]).await.unwrap();
                let expected = b"\x05\x01\x00\x03\x0ctest.invalid\x00\x16";
                let mut request = vec![0; expected.len()];
                proxy.read_exact(&mut request).await.unwrap();
                assert_eq!(request, expected);
                proxy
                    .write_all(b"\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00SSH-2.0")
                    .await
                    .unwrap();
            }
        );
        assert_eq!(connected, b'S');
    }
}
