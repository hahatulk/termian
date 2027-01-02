use super::tr;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::Duration;

const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/termian-vpn-helper"));
const BINARY: &str = "/Library/PrivilegedHelperTools/app.termian.vpn-helper";
const PLIST: &str = "/Library/LaunchDaemons/app.termian.vpn-helper.plist";
const SOCKET: &str = "/var/run/app.termian.vpn-helper.sock";

extern "C" {
    fn termian_vpn_client_hash(output: *mut u8) -> bool;
}

fn service(uid: u32, hash: [u8; 20]) -> String {
    let hash: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>Label</key><string>app.termian.vpn-helper</string>
    <key>ProgramArguments</key>
    <array><string>{BINARY}</string><string>{uid}</string><string>{hash}</string></array>
    <key>Sockets</key>
    <dict>
        <key>VPN</key>
        <dict>
            <key>SockPathName</key><string>{SOCKET}</string>
            <key>SockPathOwner</key><integer>{uid}</integer>
            <key>SockPathMode</key><integer>384</integer>
        </dict>
    </dict>
</dict>
</plist>
"#
    )
}

fn installer(plist: &str) -> String {
    let bytes = STANDARD.encode(HELPER);
    let digest = STANDARD.encode(Sha256::digest(HELPER));
    format!(
        r#"set -eu
umask 077
bin={BINARY}
plist={PLIST}
tools=/Library/PrivilegedHelperTools
if [ ! -e "$tools" ]; then /bin/mkdir -m 755 "$tools"; fi
for dir in "$tools" /Library/LaunchDaemons; do
    [ -d "$dir" ] && [ ! -L "$dir" ] || exit 1
    [ "$(/usr/bin/stat -f '%u:%Lp' "$dir")" = 0:755 ] || exit 1
done
stage=$(/usr/bin/mktemp -d "$tools/.termian.XXXXXXXX")
trap '/bin/rm -rf "$stage"' EXIT
printf '%s' '{bytes}' | /usr/bin/base64 -D > "$stage/helper"
[ "$(/usr/bin/openssl dgst -sha256 -binary "$stage/helper" | /usr/bin/base64)" = '{digest}' ]
printf '%s' '{plist}' > "$stage/service"
/usr/sbin/chown root:wheel "$stage/helper" "$stage/service"
/bin/chmod 755 "$stage/helper"
/bin/chmod 644 "$stage/service"
if [ -f "$bin" ]; then /bin/cp -p "$bin" "$stage/old"; fi
if [ -f "$plist" ]; then /bin/cp -p "$plist" "$stage/previous"; fi
if /bin/launchctl print system/app.termian.vpn-helper >/dev/null 2>&1; then
    /bin/launchctl bootout system/app.termian.vpn-helper
fi
if /bin/mv -f "$stage/helper" "$bin" && /bin/mv -f "$stage/service" "$plist" &&
    /bin/launchctl bootstrap system "$plist"; then exit 0; fi
/bin/rm -f "$bin" "$plist"
if [ -f "$stage/old" ]; then /bin/mv "$stage/old" "$bin"; fi
if [ -f "$stage/previous" ]; then
    /bin/mv "$stage/previous" "$plist"
    /bin/launchctl bootstrap system "$plist"
fi
exit 1"#
    )
}

fn connect() -> io::Result<UnixStream> {
    let mut socket = UnixStream::connect(SOCKET)?;
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    if unsafe { libc::getpeereid(socket.as_raw_fd(), &mut uid, &mut gid) } != 0 || uid != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let limit = Some(Duration::from_secs(10));
    socket.set_read_timeout(limit)?;
    socket.set_write_timeout(limit)?;
    let mut ready = [0];
    socket.read_exact(&mut ready)?;
    if ready != [1] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(socket)
}

pub(super) fn open() -> Result<UnixStream, String> {
    let failed = tr("Could not install the Termian VPN helper. Approve the administrator request to use system VPN.");
    let uid = unsafe { libc::geteuid() };
    let mut hash = [0; 20];
    if uid == 0 || !unsafe { termian_vpn_client_hash(hash.as_mut_ptr()) } {
        return Err(tr("Could not verify this copy of Termian.").into());
    }
    let plist = service(uid, hash);
    if fs::read_to_string(PLIST).as_deref().ok() != Some(&plist)
        || fs::read(BINARY).as_deref().ok() != Some(HELPER)
    {
        let status = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "do shell script (item 1 of argv) with administrator privileges",
                "-e",
                "end run",
            ])
            .arg(installer(&plist))
            .output()
            .map_err(|_| failed)?;
        if !status.status.success() {
            return Err(failed.into());
        }
    }
    connect().map_err(|_| tr("Could not reach the Termian VPN helper. Allow it in System Settings > Login Items.").into())
}
