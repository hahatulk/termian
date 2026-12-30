# Termian

Termian is an SSH and SFTP client for macOS, Windows, Linux and Android. Save hosts and credentials in an encrypted Vault, connect to several servers at once and edit remote files over the same SSH connection. Vaults stay on your device unless you set up [your own sync server](cloud-sync-server/README.md).

[Download Termian](https://github.com/hahatulk/termian/releases) · [Screenshots](#screenshots) · [Build from source](#build-from-source) · [Get help](#get-help)

## Installation

| Platform | Package |
| --- | --- |
| macOS 11 or later, Apple Silicon | Open the `.dmg` and drag Termian to Applications. |
| Windows x64 | Run the `-setup.exe` installer or use the portable `.exe`. |
| Linux x86_64 | Install the RPM or make the AppImage executable and run it. |
| Android 8 or later, ARM64 or x86_64 | Install the `.apk`. |

Linux needs a running Secret Service provider to open the Vault. If FUSE is unavailable, launch the AppImage with `--appimage-extract-and-run`.

## Connect to your first host

1. Open **Vaults > Hosts** and add an SSH host.
2. Enter the server address, username and password or SSH key. Save the host.
3. Select the host to connect. Before trusting a new host key, compare its fingerprint with the one from your server administrator.
4. Run `pwd` to check the remote working directory.

On desktop, **Import SSH Config** imports named `Host` entries. Review the imported settings before connecting. The importer rejects `Include`, `Match` and `ProxyCommand`.

### Work with remote files

Open **SSH Explorer** from the terminal toolbar. Select **Follow terminal directory** to track folder changes when shell integration is active.

- On desktop, double-click a file to edit it. Right-click for actions. Hold Ctrl or Command to select several items. Drag files or folders onto the panel to upload them.
- On Android, tap a file to preview it. Long-press to start a selection, tap more items, then open the three-dot menu. Choose **Edit** or **Edit in another app**. After editing a local copy, return to Termian, review the text and tap **Save** to upload it.

The editor accepts UTF-8 files up to 1 MiB. The file menu lets you copy or move items within the connection, change permissions, create hard links, search folders, check disk usage and save local backups. Archive operations use temporary local storage. You can create ZIP and TAR.GZ archives and extract ZIP, TAR, TAR.GZ, TAR.XZ and TAR.BZ2 files into new folders.

For a separate two-panel transfer view on desktop, open **SFTP**. For other protocols, open **New Tab > File Clients**. Install OpenSSH `scp` for SCP, `rclone` for FTP, FTPS, SMB and S3, or `nfs-ls` and `nfs-cp` for NFS.

### Configure Vault sync

1. [Start a sync server](cloud-sync-server/README.md) on a machine you control.
2. In **Settings > Account**, enter its URL, access token and encryption password. Use the same values on each device.
3. To pause sync for every Vault on this device, turn off **Enable server sync**. Turn it back on to reuse the saved credentials and hourly sync preference.

The Sync action appears only when the server is configured and sync is enabled. On Android, open the navigation drawer and tap the current Vault name to choose a local or remote Vault.

### Other tools

- On desktop, split terminal tabs, set up port forwarding, record command macros or open **New Tab > Network Diagnostics**.
- For RDP or VNC, choose the protocol in the host editor. Android can edit these hosts. Connect from the desktop viewer. Check an unfamiliar RDP certificate fingerprint with the administrator before accepting it.
- To use the optional AI assistant, open **AI** in a terminal and select a provider and model. Review the masked message and attachments for secrets before sending. Check suggested commands before running them on the connected host.

See the [project specification](spec.md) for protocol limits, storage formats and security settings.

## Screenshots

<table>
  <tr>
    <td align="center"><a href="https://github.com/user-attachments/assets/4d2edd91-a4ea-47c8-a944-ab96992bca8e"><img src="https://github.com/user-attachments/assets/4d2edd91-a4ea-47c8-a944-ab96992bca8e" alt="Terminal" width="400"></a><br>Terminal</td>
    <td align="center"><a href="https://github.com/user-attachments/assets/bf0001af-9abf-4fce-95f3-3d3bd9c47117"><img src="https://github.com/user-attachments/assets/bf0001af-9abf-4fce-95f3-3d3bd9c47117" alt="Vault and host editor" width="400"></a><br>Vault and host editor</td>
  </tr>
  <tr>
    <td align="center"><a href="https://github.com/user-attachments/assets/c30cb794-2966-485e-a2a1-67dbfa10b30c"><img src="https://github.com/user-attachments/assets/c30cb794-2966-485e-a2a1-67dbfa10b30c" alt="Sync settings" width="400"></a><br>Sync settings</td>
    <td align="center"><a href="https://github.com/user-attachments/assets/835bfa61-1e41-4c76-b017-0724b1a12ee9"><img src="https://github.com/user-attachments/assets/835bfa61-1e41-4c76-b017-0724b1a12ee9" alt="Server panel" width="300"></a><br>Server panel</td>
  </tr>
  <tr>
    <td align="center" colspan="2"><a href="https://github.com/user-attachments/assets/de8ee1d1-95ec-4f90-a13a-d6150da6936f"><img src="https://github.com/user-attachments/assets/de8ee1d1-95ec-4f90-a13a-d6150da6936f" alt="Update channels" width="400"></a><br>Update channels</td>
  </tr>
</table>

## Build from source

```bash
git clone https://github.com/hahatulk/termian.git
cd termian
```

### Desktop

Install Rust and CMake 3.21 or later. Use stable Rust on macOS and Windows. On Linux, use Rust 1.99.1.

- macOS: install Xcode Command Line Tools, run `brew install openssl@3 json-c libusb krb5`, then `export MACOSX_DEPLOYMENT_TARGET=11.0`.
- Windows x64: install MSVC and the Windows SDK. Set `VCPKG_ROOT` to the vcpkg directory and run `vcpkg install --triplet x64-windows-static-md openssl zlib json-c libusb`.
- Ubuntu: install the Linux dependencies from the [build workflow](.github/workflows/release.yml). Run `rustup toolchain install 1.99.1` and `rustup override set 1.99.1` in the checkout.

Build the remote desktop viewer and start the client from the repository root:

```bash
cmake -P remote-desktop/freerdp.cmake
cargo build --locked --manifest-path remote-desktop/Cargo.toml --target-dir target
cargo run --locked --bin termian-native
```

The [CMake script](remote-desktop/freerdp.cmake) downloads FreeRDP, verifies the archive and installs the libraries under `target/freerdp`. Repeat the CMake step when the script changes or the libraries are missing.

### Android

On macOS or x86_64 Linux, install JDK 21, Python 3, `zip`, the Android SDK command-line tools and stable Rust through `rustup`. Set `ANDROID_SDK_ROOT` to your SDK directory. From the repository root, run:

```bash
sdkmanager --install 'platforms;android-37.0' 'build-tools;37.0.0' 'ndk;28.2.13676358'
rustup target add aarch64-linux-android x86_64-linux-android
./scripts/build-android.sh
```

The [build script](scripts/build-android.sh) writes `dist/android/termian-debug.apk`.

## Get help

Search [GitHub Issues](https://github.com/hahatulk/termian/issues) or open an issue with your operating system, Termian version, steps to reproduce and the error message. Remove credentials, host addresses and private session data before posting.

## Contributing

[@hahatulk](https://github.com/hahatulk) maintains Termian with [project contributors](https://github.com/hahatulk/termian/graphs/contributors). Read the [development rules](AGENTS.md), run `cargo test --locked` from the repository root and submit a pull request. For server changes, follow the [server test instructions](cloud-sync-server/README.md#contributing).

## License

[MIT](LICENSE)
