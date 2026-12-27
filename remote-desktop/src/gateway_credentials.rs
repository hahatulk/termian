use crate::profile::Profile;
use anyhow::{bail, ensure, Result};
use zeroize::Zeroizing;

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn entry(profile: &Profile) -> Result<keyring::Entry> {
    use anyhow::Context;
    use sha2::{Digest, Sha256};

    ensure!(
        profile.separate_gateway_account,
        "Choose a separate RD Gateway account."
    );
    let account = profile.gateway_account();
    ensure!(
        !profile.gateway_user.trim().is_empty(),
        "Enter the RD Gateway username."
    );
    ensure!(
        !account.chars().any(char::is_control),
        "Invalid RD Gateway username."
    );
    let mut hash = Sha256::new();
    hash.update(profile.gateway_endpoint()?);
    hash.update([0]);
    hash.update(account);

    keyring::Entry::new("Termian RD Gateway", &format!("{:x}", hash.finalize()))
        .context("Could not open the system credential store.")
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn save(profile: &Profile, password: &str) -> Result<()> {
    use anyhow::Context;
    ensure!(!password.is_empty(), "Enter the RD Gateway password.");
    entry(profile)?
        .set_password(password)
        .context("Could not save the RD Gateway password.")
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn forget(profile: &Profile) -> Result<()> {
    use anyhow::Context;
    match entry(profile)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("Could not delete the RD Gateway password."),
    }
}

pub fn password(profile: &Profile, typed: &str) -> Result<Zeroizing<String>> {
    ensure!(
        profile.separate_gateway_account,
        "Choose a separate RD Gateway account."
    );
    if !typed.is_empty() {
        return Ok(Zeroizing::new(typed.to_owned()));
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        use anyhow::Context;
        match entry(profile)?.get_password() {
            Ok(password) => return Ok(Zeroizing::new(password)),
            Err(keyring::Error::NoEntry) => {}
            Err(error) => return Err(error).context("Could not read the RD Gateway password."),
        }
    }
    bail!("Enter the RD Gateway password.")
}
