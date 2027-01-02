use std::path::PathBuf;

use portable_pty::CommandBuilder;

use super::{route, Session, SshTarget};

fn executable() -> Option<PathBuf> {
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("SystemRoot")?).join(r"System32\OpenSSH\ssh.exe");
    #[cfg(not(windows))]
    let path = PathBuf::from("/usr/bin/ssh");
    path.is_file().then_some(path)
}

pub fn openssh_available(target: &SshTarget) -> bool {
    target.options.vpn.is_none() && target.options.gateway.is_none() && target.options.route.jumps.trim().is_empty()
        && target.options.route.proxy.trim().is_empty()
        && executable().is_some()
}

pub fn openssh(target: &SshTarget, columns: u16, rows: u16) -> Result<Session, String> {
    let path = executable().ok_or("System OpenSSH is unavailable.")?;
    let command = command(path, target)?;
    super::local_command_with_history(command, columns, rows, None, true)
}

fn command(program: PathBuf, target: &SshTarget) -> Result<CommandBuilder, String> {
    if target.options.vpn.is_some() || target.options.gateway.is_some() || !target.options.route.jumps.trim().is_empty()
        || !target.options.route.proxy.trim().is_empty()
    {
        return Err("OpenSSH fallback requires a direct connection.".into());
    }
    if !route::valid_hostname(&target.host)
        || target.port == 0
        || target
            .username
            .as_deref()
            .is_some_and(|user| !route::valid_username(user))
    {
        return Err("Invalid OpenSSH destination.".into());
    }
    let path = target
        .known_hosts
        .to_str()
        .ok_or("OpenSSH could not use the Termian known hosts file.")?;
    if !target.known_hosts.is_absolute()
        || path.contains('"')
        || path.contains("${")
        || path.chars().any(char::is_control)
    {
        return Err("OpenSSH could not use the Termian known hosts file.".into());
    }
    let path = path.replace('%', "%%");
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    #[cfg(not(windows))]
    if path.contains('\\') {
        return Err("OpenSSH could not use the Termian known hosts file.".into());
    }
    let known_hosts = format!("UserKnownHostsFile=\"{path}\"");
    let interval = format!("ServerAliveInterval={}", target.options.keepalive);
    let mut command = CommandBuilder::new(program);
    command.args([
        "-F",
        "none",
        "-tt",
        "-e",
        "none",
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "GlobalKnownHostsFile=none",
        "-o",
        &known_hosts,
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ConnectTimeout=20",
        "-o",
        &interval,
        "-p",
        &target.port.to_string(),
    ]);
    if let Some(user) = &target.username {
        command.args(["-l", user]);
    }
    for file in target
        .identity_files
        .iter()
        .filter(|file| file.is_absolute() && file.is_file())
    {
        if let Some(path) = file
            .to_str()
            .filter(|path| !path.contains('%') && !path.contains("${"))
        {
            command.args(["-i", path]);
        }
    }
    command.args(["--", &target.host]);
    command.env("TERM", &target.options.term);
    command.env("SSH_ASKPASS_REQUIRE", "never");
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_does_not_read_ssh_config_or_bypass_a_proxy() {
        let mut target = SshTarget::new("test.invalid", Some("operator".into()));
        let dir = tempfile::tempdir().unwrap();
        target.known_hosts = dir.path().join("known hosts");
        let binary = PathBuf::from("ssh");
        let command = command(binary.clone(), &target).unwrap();
        let args = command.get_argv();
        assert_eq!(&args[1..3], ["-F", "none"]);
        assert!(args.iter().any(|arg| arg == "StrictHostKeyChecking=ask"));
        assert_eq!(&args[args.len() - 2..], ["--", "test.invalid"]);

        target.options.route.proxy = "socks5://proxy.invalid".into();
        assert!(super::command(binary, &target).is_err());
    }
}
