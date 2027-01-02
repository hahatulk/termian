import base64
import os
import plistlib
import subprocess
import sys
from pathlib import Path


app, extension, scratch = map(Path, sys.argv[1:])
team = os.environ["APPLE_TEAM_ID"]
info = app / "Contents/Info.plist"
host = plistlib.loads(info.read_bytes())
bundle = host["CFBundleIdentifier"]
provider = bundle + ".vpn"
group = f"{team}.{provider}"
network = "com.apple.developer.networking.networkextension"
install = "com.apple.developer.system-extension.install"
tunnel = "packet-tunnel-provider-systemextension"


def provision(target, name, identifier):
    profile = target / "Contents/embedded.provisionprofile"
    secret = os.environ.pop(f"APPLE_{name.upper()}_PROVISION_PROFILE")
    profile.write_bytes(base64.b64decode("".join(secret.split()), validate=True))
    data = subprocess.check_output(["security", "cms", "-D", "-i", profile])
    profile_info = plistlib.loads(data)
    allowed = profile_info["Entitlements"]
    app_id = profile_info["ApplicationIdentifierPrefix"][0] + "." + identifier
    rights = {
        "com.apple.application-identifier": app_id,
        "com.apple.developer.team-identifier": team,
        network: [tunnel],
    }
    if name == "app":
        rights[install] = True
    if (tunnel not in allowed.get(network, [])
            or any(allowed.get(k) != v for k, v in rights.items() if k != network)):
        sys.exit(f"The Developer ID profile for {identifier} does not grant the required entitlements.")
    if name == "vpn":
        rights["com.apple.security.app-sandbox"] = True
        rights["com.apple.security.network.client"] = True
        rights["com.apple.security.application-groups"] = [group]
    (scratch / f"{name}.entitlements").write_bytes(plistlib.dumps(rights))


provision(app, "app", bundle)
provision(extension, "vpn", provider)
host["NSSystemExtensionUsageDescription"] = "Termian uses OpenVPN or WireGuard to route traffic for apps on this Mac."
info.write_bytes(plistlib.dumps(host))
settings = {
    "CFBundleIdentifier": provider,
    "CFBundleName": "Termian VPN",
    "CFBundleDisplayName": "Termian VPN",
    "CFBundleExecutable": "termian-vpn",
    "CFBundlePackageType": "SYSX",
    "NetworkExtension": {
        "NEMachServiceName": group + ".tunnel",
        "NEProviderClasses": {"com.apple.networkextension.packet-tunnel": "TermianTunnel"},
    },
}
for key in ("CFBundleVersion", "CFBundleShortVersionString", "LSMinimumSystemVersion", "NSSystemExtensionUsageDescription"):
    settings[key] = host[key]
(extension / "Contents/Info.plist").write_bytes(plistlib.dumps(settings))
