use std::io;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use std::sync::Arc;
use tokio_rustls::{rustls, TlsConnector};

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

pub(crate) trait Transport: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyKind {
    Socks5,
    Http,
    Https,
}

impl ProxyKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Socks5 => "SOCKS5",
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
        }
    }
}

pub(super) fn proxy_address(proxy: &str) -> io::Result<(ProxyKind, &str, u16)> {
    let invalid = || rejected("Use http://host:port, https://host:port or socks5://host:port for the SSH proxy.");
    let (scheme, address) = proxy.split_once("://").ok_or_else(invalid)?;
    let (kind, default_port) = match scheme {
        "http" => (ProxyKind::Http, 8080),
        "https" => (ProxyKind::Https, 443),
        "socks5" => (ProxyKind::Socks5, 1080),
        _ => return Err(invalid()),
    };
    let (host, port) = endpoint(address, default_port).ok_or_else(|| rejected("Invalid SSH proxy address."))?;
    Ok((kind, host, port))
}

pub(crate) async fn negotiate_proxy(
    socket: impl Transport,
    proxy: ProxyKind,
    host: &str,
    credentials: Option<(&str, &str)>,
    target: Option<(&str, u16)>,
) -> io::Result<Box<dyn Transport>> {
    let mut stream: Box<dyn Transport> = if proxy == ProxyKind::Https {
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        Box::new(
            TlsConnector::from(Arc::new(config))
                .connect(name, socket)
                .await?,
        )
    } else {
        Box::new(socket)
    };
    if let Some((destination, port)) = target {
        let host = destination.trim_matches(['[', ']']);
        if !valid_hostname(host) || port == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match proxy {
            ProxyKind::Socks5 => socks_connect(&mut stream, host, port, credentials).await?,
            ProxyKind::Http | ProxyKind::Https => {
                http_connect(&mut stream, host, port, credentials).await?
            }
        }
    } else if proxy == ProxyKind::Socks5 {
        socks_auth(&mut stream, credentials).await?;
    }
    Ok(stream)
}

async fn http_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    host: &str,
    port: u16,
    credentials: Option<(&str, &str)>,
) -> io::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use zeroize::Zeroizing;
    let destination = authority(host, port);
    let mut request = Zeroizing::new(format!("CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\n"));
    if let Some((username, password)) = credentials {
        let pair = Zeroizing::new(format!("{username}:{password}"));
        request.push_str("Proxy-Authorization: Basic ");
        STANDARD.encode_string(pair.as_bytes(), &mut request);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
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
            return Err(rejected("HTTP proxy refused the CONNECT request."));
        }
    }
    Err(rejected("HTTP proxy response headers exceed 16 KiB."))
}

async fn socks_auth(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    credentials: Option<(&str, &str)>,
) -> io::Result<()> {
    let method = if credentials.is_some() { 2 } else { 0 };
    stream.write_all(&[5, 1, method]).await?;
    let mut reply = [0; 2];
    stream.read_exact(&mut reply).await?;
    if reply != [5, method] {
        return Err(rejected("SOCKS5 proxy rejected the authentication method."));
    }
    if let Some((username, password)) = credentials {
        let mut auth = zeroize::Zeroizing::new(Vec::with_capacity(513));
        auth.push(1);
        for value in [username, password] {
            auth.push(u8::try_from(value.len()).map_err(|_| rejected("SOCKS5 credentials are too long."))?);
            auth.extend_from_slice(value.as_bytes());
        }
        stream.write_all(&auth).await?;
        stream.read_exact(&mut reply).await?;
        if reply != [1, 0] {
            return Err(rejected("SOCKS5 authentication failed."));
        }
    }
    Ok(())
}

async fn socks_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    host: &str,
    port: u16,
    credentials: Option<(&str, &str)>,
) -> io::Result<()> {
    socks_auth(stream, credentials).await?;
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
        return Err(rejected("SOCKS5 proxy refused the CONNECT request."));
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
    async fn proxy_credentials_are_sent_only_with_the_requested_method() {
        let (mut client, mut proxy) = tokio::io::duplex(512);
        let auth = Some(("user", "pass"));
        proxy.write_all(b"\x05\x02\x01\x00").await.unwrap();
        socks_auth(&mut client, auth).await.unwrap();
        let mut bytes = [0; 14];
        proxy.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"\x05\x01\x02\x01\x04user\x04pass");
        proxy.write_all(b"\x05\x00").await.unwrap();
        assert!(socks_auth(&mut client, auth).await.is_err());

        let (mut client, mut proxy) = tokio::io::duplex(512);
        proxy.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await.unwrap();
        assert!(http_connect(&mut client, "test.invalid", 22, auth).await.is_err());
        drop(client);
        let mut request = String::new();
        proxy.read_to_string(&mut request).await.unwrap();
        assert!(request.ends_with("\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\n\r\n"));
    }

    #[tokio::test]
    async fn http_connect_preserves_ssh_identification() {
        let (mut client, mut proxy) = tokio::io::duplex(128);
        let (connected, ()) = tokio::join!(
            async {
                http_connect(&mut client, "::1", 2222, None).await.unwrap();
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
                socks_connect(&mut client, "test.invalid", 22, None)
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
