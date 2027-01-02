use super::{
    network::{Network, RUNTIME},
    tr, Driver, Profile, Progress, Status,
};
use crate::session::route::{self, ProxyKind, Transport};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;

pub(super) fn validate(profile: &Profile) -> Result<(), String> {
    let Profile::Proxy {
        proxy,
        server,
        username,
        password,
    } = profile
    else {
        return Err(super::missing());
    };
    if !route::endpoint(server, 0).is_some_and(|(host, _)| host.len() <= 253) {
        return Err(tr("Enter the proxy host and port.").into());
    }
    if username.is_empty() != password.is_empty()
        || (*proxy != ProxyKind::Socks5 && username.contains(':'))
        || [username, password]
            .iter()
            .any(|s| s.len() > 255 || s.chars().any(char::is_control))
    {
        return Err(tr("Check the proxy username and password.").into());
    }
    Ok(())
}

async fn open(profile: &Profile, target: Option<(&str, u16)>) -> io::Result<Box<dyn Transport>> {
    let Profile::Proxy {
        proxy,
        server,
        username,
        password,
    } = profile
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let (host, port) = route::endpoint(server, 0).ok_or(io::ErrorKind::InvalidInput)?;
    let socket = TcpStream::connect((host, port)).await?;
    let credentials = (!username.is_empty()).then_some((username.as_str(), password.as_str()));
    route::negotiate_proxy(socket, *proxy, host, credentials, target).await
}

pub(super) async fn connect(
    profile: &Profile,
    host: &str,
    port: u16,
) -> io::Result<Box<dyn Transport>> {
    timeout(Duration::from_secs(12), open(profile, Some((host, port)))).await?
}

pub(super) fn check(profile: &Profile) -> Result<(), String> {
    RUNTIME.block_on(async {
        timeout(Duration::from_secs(8), open(profile, None))
            .await
            .map_err(|_| tr("VPN connection timed out."))?
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
}

#[derive(Default)]
pub(super) struct Client(Mutex<Option<Arc<Network>>>);

impl Driver for Client {
    fn network(&self) -> Option<Arc<Network>> {
        self.0.lock().unwrap().clone()
    }

    fn status(&self, _: &Profile) -> Result<Status, String> {
        Ok(if self.network().is_some() {
            Status::Up
        } else {
            Status::Down
        })
    }

    fn start(&self, profile: &Profile, _: Progress) -> Result<(), String> {
        validate(profile)?;
        *self.0.lock().unwrap() = Some(Arc::new(Network::proxy(profile.clone())));
        Ok(())
    }

    fn stop(&self, _: &Profile) -> Result<(), String> {
        if let Some(network) = self.0.lock().unwrap().take() {
            network.close();
        }
        Ok(())
    }
}
