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

On Windows, Termian downloads and verifies the update while your sessions stay open. Windows PowerShell replaces the EXE after Termian exits. Select **Restart to update** in **Settings > Version** to reopen Termian automatically, or quit normally to use the update next time.

Linux needs a running Secret Service provider to open the Vault. If FUSE is unavailable, launch the AppImage with `--appimage-extract-and-run`.

## Connect to your first host

1. Open **Servers** and select **New Host**. On Android, tap **+ > Host** in the Vault and choose SSH, RDP or VNC above the address.
2. Enter the server address, username and password or SSH key. The desktop editor saves changes automatically. On Android, tap **Save**.
3. In the desktop list, double-click the host or select it and click **SSH** in the details panel. In grid view, in narrow windows and on Android, select the host once. Before trusting a new host key, compare its fingerprint with the one from your server administrator.
4. Run `pwd` to check the remote working directory.

Use the path above the host cards to return to a parent group or **All hosts**. On Android, tap **Search** to find a host by name, address or group. Use the sort button to switch between grid and list views. Tap a group card to open it. In list view, tap a group without subgroups to fold its servers. Long-press a group or server for actions.

On desktop, use `Tab` and `Shift+Tab` to move between controls. A thin outline shows which control has keyboard focus. Click in a text field to place the cursor. Hold `Shift` and click to extend the selection.

On desktop, click the dot at the bottom right of a host icon to check reachability. Green means the host replied or its local SSH port accepted a connection. Red means the check failed. The flag at the bottom left comes from a local IP database. On Android, choose **Ping** from the host menu to resolve a hostname. A flag can appear even if the host blocks ping. Private addresses have no flag.

To import named `Host` entries from an SSH config file, select **Import** in the desktop Servers toolbar or tap **+ > Import SSH config** in the Android Vault. Review the imported settings before connecting. The importer rejects `Include`, `Match` and `ProxyCommand`.

### Organize hosts

On desktop, click the bookmark on a card to add a favorite. **Favorites** and **Connected** can be combined with a group name or tags. Drag a host onto a folder to move it. Drop it on another host to set the order. Drag a folder onto another folder to nest it. To change the order, drop it on the edit button at the right of the target folder. Press Ctrl+Z within 12 seconds to undo a move, rename, tag change or deletion after closing the editor.

On Android, long-press a server and choose **Favorites** to add or remove a bookmark. Open the sort menu to filter by **Favorites** or **Connected**, or sort by address, CPU, RAM or disk. In list view, the same menu has **Collapse all** and **Expand all**. Long-press a server and choose **Move** to pick a group and position. For a group, open its editor and tap **Move**. Tap **Undo** above the list within 12 seconds to undo a move, rename, tag change or deletion.

On desktop, enter an address in **New Host** or **Host Details**. Termian updates the list as you type and saves to disk after a 300 ms pause or when you close the editor. Click **Save** to write the host to the Vault and close the editor without connecting. **Connect** starts a session. Drop-down lists open over the form and scroll independently.

Host Details lets you set the environment, hardware, icon and country. On desktop, use the back arrow next to **Environment Variables** or **Select Color Theme** to return to the host form. Select a saved **Jump Host** to use that server's SSH credentials. Enable **Resume via tmux** before connecting if the server has tmux and you want to return to a running task after a network interruption.

Right-click a host to choose a protocol and port for one connection. Telnet and Raw TCP send unencrypted traffic. RDP and VNC open in tabs. Choose **Separate window** to combine multiple RDP sessions in a grid or record input.

While RDP or VNC connects, the tab or separate window shows the current step above a scrolling log. VPN and remote desktop steps appear in the same log. Times prefixed with `+` start at the RDP or VNC connection attempt. Press Esc to cancel before the first frame arrives.

If RDP fails, check the log. The error includes the route, port and FreeRDP error code when available. A TCP error can also include the operating system's socket error. For VPN connections, check the final VPN line to see whether the tunnel could resolve the host and reach the destination port.

In a desktop RDP tab, open **File transfer** to upload a file or share a folder with read/write access. Select **USB devices** to connect or disconnect a device. These controls appear above the remote desktop when the session starts.

On Android, tap an RDP or VNC card to connect. Long-press it and choose **Connection settings** for a single session. Use **New Tab > Quick Connect** for SSH, RDP, VNC, TCP or Telnet. Choose **Import RDP file** to review a `.rdp` profile before connecting. The RDP form for Quick Connect can export a profile without passwords.

Tap to click, hold to right-click, drag to move an item or pinch to zoom. The actions menu has the system keyboard, input recording and replay. In RDP, **Touch** sends touch events to the server. **Upload file** and **Share a folder copy** use the Android file picker. Edits on the server affect the temporary copy. Before disconnecting, choose **Stop sharing folder**, then **Save folder copy** and select a destination without a `Termian` subfolder.

RDP tabs start in **Direct** mode. Windows receives key presses, repeats and releases and uses its own keyboard layout. Select **Mac** on macOS or **Local** on other systems to type with your local layout. Switch modes on the toolbar or, in a narrow tab, under **Keyboard**.

In RDP or VNC, click the target field and select **Paste text** on the toolbar. In a narrow tab, use the clipboard icon or open **Keyboard** and select **Paste text**. Termian types up to 64 KiB from your local clipboard, even when clipboard sharing is off. Each line break presses Enter. Wait for Termian to finish typing before you press another key. The on-screen keyboard opens below the desktop, which shrinks to fit.

Click **Full screen** at the right of the toolbar or press Ctrl+Alt+Enter. The toolbar stays above the remote desktop in full screen. Click the remote desktop to send Ctrl+C, Ctrl+V or Alt+Tab. On macOS, Command+C and Command+V work too. Turn on **Share clipboard** to copy between computers. If the local system intercepts Alt+Tab, click **Alt+Tab** on the toolbar. **Keyboard** also has buttons for these shortcuts and Ctrl+Alt+Del.

### Use a VPN tunnel

On macOS or Windows, open **VPN > New VPN tunnel**. Choose OpenVPN, WireGuard, SOCKS5, HTTP or HTTPS.

For **OpenVPN**, select **Import .ovpn** and choose a trusted, self-contained OpenVPN client file (UTF-8, up to 1 MiB) with `remote` and embedded certificates or a peer fingerprint. Use `dev tun` or a named TUN device such as `dev tunrw` or `dev tun0`. Termian rejects scripts, plugins and external certificate files. If the embedded private key is encrypted, enter its passphrase and click **Check** beside the field. Termian checks the passphrase locally without saving the profile or connecting to the VPN. Enter the VPN username and password separately if required. Name the tunnel and select **Save**.

For **WireGuard**, select **Import .conf** and choose a UTF-8 client file up to 1 MiB. Termian accepts one `[Interface]` with `PrivateKey` and `Address` and one `[Peer]` with `PublicKey`, `Endpoint` and `AllowedIPs`. You can include one IPv4 and one IPv6 address, `DNS`, `MTU`, `ListenPort`, `PresharedKey` and `PersistentKeepalive`. Scripts and other directives are rejected. Only addresses in `AllowedIPs` can pass through the tunnel. Include your tunnel DNS servers in those networks.

For **SOCKS5**, **HTTP** or **HTTPS**, enter the proxy address as `host:port` or `[IPv6]:port`. Fill in both username and password if required. SOCKS5 and HTTP send credentials without transport encryption. HTTPS verifies the proxy certificate before sending credentials. Enter a destination IP and port to try **Test connection**. **Check availability** checks the proxy itself. HTTP authentication takes place on the CONNECT request to the destination.

Proxies carry TCP connections inside Termian. The proxy resolves destination hostnames. To use one in a local terminal, click **Connect**, then open a new tab and run a program that supports proxy settings. Other apps keep their system settings. Proxies do not carry ICMP ping. For an SSH-only proxy without credentials, you can also use the **SSH proxy** field with `socks5://`, `http://` or `https://`.

Select the tunnel or proxy under **VPN** in the host editor or when connecting to a new SSH or SFTP address. Use the same VPN for a host and its SSH gateway.

When you open a saved host with a VPN, choose **Via VPN** or **Connect directly**. Use **Connect directly** if you are already on the host's network. The choice applies to this session only. Press Esc to cancel. For a group of hosts, the choice applies to the hosts listed in the dialog. Host pings still use the saved tunnel.

After you choose **Via VPN**, the RDP or VNC tab or window opens immediately. While OpenVPN connects, a live log shows the time of each step, from name resolution and the TLS handshake to tunnel setup. If OpenVPN fails, the log and error stay on screen. SSH and SFTP show the same steps in the login log. Telnet and Raw TCP show them in the terminal. The log excludes passwords, private keys and profile contents. Closing a tab or window while it waits for the VPN leaves other sessions on the same tunnel running.

On macOS, **Connect VPN** uses the saved OpenVPN or WireGuard profile for all apps, including existing terminal tabs. If the app has no bundled VPN extension, macOS asks for administrator approval to install the Termian VPN helper on the first connection. Termian never receives the administrator password. The helper accepts the approved build for your macOS account. Reconnecting with that build needs no new approval. Updating or rebuilding Termian or switching accounts can require approval again. OpenVPN and WireGuard run in Termian. The helper receives network settings and IP packets.

If your build includes the signed Termian VPN extension, move Termian to Applications and approve the extension and VPN configuration in System Settings. Termian passes the profile to the extension when connecting. Neither mode reads the VPN password from Keychain. Vault authentication is separate.

The profile and VPN server determine the routes and DNS settings. A split tunnel carries only the specified networks. A default route covers the corresponding IP family. To use the system routes for a host with a saved VPN, choose **Connect directly**. A WireGuard profile can run in only one mode at a time. Select **Disconnect** or quit Termian to stop the system VPN. Only one Termian system VPN can run at a time.

To remove the helper, quit Termian and run these commands in Terminal:

```bash
sudo launchctl bootout system/app.termian.vpn-helper
sudo rm -f /Library/LaunchDaemons/app.termian.vpn-helper.plist /Library/PrivilegedHelperTools/app.termian.vpn-helper
```

**Via VPN** and **Test connection** use a separate in-app tunnel without administrator approval. Sessions across Vaults share this tunnel. Termian uses the DNS servers supplied by OpenVPN or configured in the WireGuard profile for hostnames inside it. If none are available, enter the host's IP address. If the tunnel fails, Termian closes the affected connections and never retries them directly.

On Windows, **Connect VPN** keeps the in-app tunnel open. To use it with programs that support `socks5h` proxy settings, open a new local terminal in Termian. **Disconnect** releases the tunnel after the last session or test ends.

For OpenVPN and WireGuard, **Check availability** pings the server or checks the public test address over the system network. **Test connection** starts or reuses the tunnel and checks the internal test address through it if you supplied one. Enter an IP for ping or an IP and port for TCP. Enclose IPv6 addresses in brackets when specifying a port.

Termian keeps saved L2TP/IPsec profiles but cannot start them without a system VPN. To replace one, edit the tunnel and import an OpenVPN profile.

Termian encrypts VPN and proxy profiles in `vpn.bin` beside the main Vault. Sync includes the profiles, embedded keys, credentials and test addresses in the encrypted **Personal** snapshot. Other Vaults use the same tunnels by ID. Sync both computers to use the tunnels without importing the files again. If two devices change the same profile, compare the changes before replacing either snapshot. Android preserves the profiles during sync but cannot connect to hosts that require a desktop VPN.

### Use the terminal

Right-click a tab to pin it. Drag a tab onto another tab to reorder it, or onto a terminal pane to split the workspace. Middle-click closes a tab. Select **Restore SSH** within three seconds to reopen a live SSH tab.

On Android phones, **Sessions** opens the session list, quick connections and local terminal. In a terminal, tap **+** for a new tab or long-press a tab to pin, move, rename or duplicate it. Tap the grid below the terminal for arrows, symbols and function keys. The three-dot menu opens terminal search. In **Workspace**, choose a second terminal and drag the divider to resize the panes. Use **Rotate split** to switch between rows and columns. **Output** shows traffic, zoom, snippets and command history. Enable shell integration at an empty prompt to copy recent output or record commands. Review the commands before replaying them. Tap a suggestion to complete a command without sending it.

On desktop, select **Output** below the terminal to open the side panel, **Snippets** for saved scripts or **Commands** for shell history. The session header has controls for splitting the terminal, switching to full screen and opening the tab menu. Click the three dots at the top left for **File access…** (macOS only), **Settings…** and **Quit Termian**. Open Vaults and SFTP from the left sidebar.

On desktop, click a command suggestion to complete the line, then press Enter to run it. Tab goes to the shell even when suggestions are visible.

Drag the left edge of the terminal side panel to resize it. Click the **×** at the top right of any panel tab to close the panel and return keyboard focus to the terminal. In **Output**, check bytes sent and received, adjust line height or switch autocomplete on or off. With shell integration enabled, choose **1**, **3**, **5** or **10** under **Copy output** to copy the output of that many recent commands. In **Snippets**, right-click a snippet and choose a quick action slot. Right-click the slot in **Output** to clear it.

Use Ctrl or Command with `+`, `-` and `0` to zoom or reset the current terminal. Check the preview before pasting multiple lines.

Open **Settings > Terminal** to change line height or appearance. Select a light or dark interface, edit HEX colors, set brightness, saturation and panel transparency, or choose separate PNG or JPEG wallpapers for the interface and terminal. You can adjust wallpaper intensity and blur and use compact rows. Desktop has a switch to disable animations. Android also has a system theme.

### Work with remote files

Select **SFTP** in the desktop SSH session toolbar or **SSH Explorer** in the Android terminal toolbar. On desktop, drag the panel edge to resize it, switch sides or open **Local files**. On Android at 720 dp or wider, SSH Explorer opens beside the terminal. Select **Follow terminal directory** to track folder changes when shell integration is active.

- On desktop, double-click a file to edit it. Right-click for actions. Hold Ctrl or Command to select several items. Drag files or folders onto the panel to upload them.
- On Android, tap a file to preview it. Long-press to start a selection, tap more items, then open the three-dot menu. Choose **Edit** or **Edit in another app**. After editing a local copy, return to Termian, review the text and tap **Save** to upload it.

The editor accepts UTF-8 files up to 1 MiB. The file menu lets you copy or move items within the connection, change permissions, create hard links, search folders, check disk usage and save local backups. Archive operations use temporary local storage. You can create ZIP and TAR.GZ archives and extract ZIP, TAR, TAR.GZ, TAR.XZ and TAR.BZ2 files into new folders.

Open **SFTP** in the desktop sidebar and use **+ SFTP** for independent tabs. You can create files and symbolic links, inspect link targets, and copy or cut files to paste in another directory on the same connection. Check the upload warning for folders and files that might contain credentials.

On Android, tap **+** in a connected SFTP tab to open another connection or switch tabs. Open the destination directory, return to the source tab and select regular files. Choose **Direct SSH copy**, check the destination tab and directory, then confirm. The file menu also lets you create a symbolic link or check its target.

For **Direct SSH copy** on desktop, connect both panels to servers and select regular files. The source must already have SSH key access to the destination and trust its host key. File data goes directly between the servers. Copying stops at an existing target or a checksum mismatch. The ordinary copy action uses local temporary storage.

Opening a remote file in an external desktop editor keeps a local draft beside the Vault in `file-drafts`. Open the same file again to resume. Termian checks write access and compares the remote file with the original before uploading. It saves a local backup and verifies the uploaded bytes. Drafts and backups are ordinary files outside the encrypted Vault.

For other protocols on desktop, open **New Tab > File Clients**. Install OpenSSH `scp` for SCP, `rclone` for FTP, FTPS, SMB and S3, or `nfs-ls` and `nfs-cp` for NFS.

### Configure Vault sync

1. [Start a sync server](cloud-sync-server/README.md) on a machine you control.
2. In **Settings > Account**, enter its URL, access token and encryption password. Use the same values on each device.
3. On desktop, open **Self-hosted cloud > Connection settings**. Choose a mode separately for **Automatic sync** and **Manual sync**. For **Auto** or **VPN**, select a **VPN tunnel** from the VPN section. Click **Save settings**.
   - **Auto** tries a direct connection first and uses the selected tunnel if the server is unreachable. An HTTP error does not trigger a retry over VPN.
   - **Directly** uses a direct connection even when a tunnel is selected.
   - **VPN** uses only the selected tunnel. If the tunnel is unavailable, sync stops.
4. To pause sync for every Vault on this device, turn off **Enable server sync**. Turn it back on to reuse the saved credentials and hourly sync preference.

On desktop, the Sync action appears when the server is configured and sync is enabled. Changing the mode in the **Sync** dialog saves the manual mode and checks for changes again. On an Android phone, open the navigation menu and tap **Sync** to set up a server, resume sync or check changes. To switch Vaults, select the current Vault name at the top of **Servers**.

### Ask the AI assistant

On desktop, select a live terminal, SFTP, RDP or VNC session, then click **Assistant** in the top bar. The button is disabled on tabs without an active connection. The chat opens on the right. Drag its left edge to resize it. Enable the assistant for the session. Use the sliders icon to choose a provider and sign in or enter an API key. Click the model name below the message field to search the provider's list or enter a model ID. Use the arrow keys and Enter to select a model. Esc closes the menu.

Termian remembers the last provider, model and Effort level for each Vault on this device. Enter API keys again in a new session. Each terminal pane has its own chats and drafts.

On desktop, use **+** beside the message to attach files, add terminal output or open server tools. Press Enter or click the up arrow to send the message immediately. Shift+Enter starts a new line. While a reply streams, you can type the next message or click the stop button. If you scroll up, the down arrow returns to the latest reply. Use the compose icon in the header to start another chat.

Termian saves completed conversations in encrypted files on this device, including sent attachments and shared command output. After restarting, reconnect to the host and enable the assistant. Select **Continue chat** to open the most recent saved conversation. Select the chat title to switch chats or turn off **Autosave this chat**. On Android, choose **Saved chats** in this menu to search the history for this connection or delete a copy. **Clear chat** clears the open conversation. Saved copies stay on the device.

On Android, select **AI assistant** in the navigation menu or tap the assistant icon below the terminal. Enable the assistant for this session and choose **API** to set the provider and model. You can ask a question without a connection. SFTP, RDP and VNC tabs have separate chats without shell access. Tap **+ > Local files** to select UTF-8 text files on your device. In SSH and SFTP, use **+ > Browse server files** to add files from the server. You can attach up to eight files per message, 1 MiB in total. Local attachments are read-only. You can review, apply and undo edits to server files.

For models that support **Effort**, select a level next to the model name or leave it on **Auto**. You can check the level before sending. The reply appears as it arrives. If the provider sends a reasoning summary, tap the timer to expand it. Termian keeps the summary out of saved chats and subsequent requests.

In an SSH session, **Collect summary** reads Linux metrics, container and service counts, error counts and project types. Choose what to include. Check your message and attachments for secrets before sending. On Android, **Review request** shows the masked conversation and attachments before you select **Send message**.

The assistant formats Markdown when a reply finishes. Scroll wide tables sideways. Copy one code block or the full reply.

In a terminal, each reply can propose up to five commands in an ordered checklist. On desktop, use the pencil to edit the next command. On Android, select **Review command** to edit it. Choose **Run** or **Skip**. Proposals expire after five minutes. To run commands in the current shell, enable shell integration and return to an empty prompt. In **Commands** mode over SSH, choose **Review command** and then **Run**. Each command in this mode runs in a separate SSH channel.

Check the exit code and masked output under each command. On desktop, expand **Output**. Termian keeps the first 16 KiB per command from the current shell. Separate SSH channels report stdout and stderr. Each result starts checked, even if the command failed. Uncheck any results you want to exclude. After the last step, choose **Send log** on desktop or **Send result and continue** on Android to send the checked results in order as one message. Your draft and attachments stay in the composer. If the request fails or you cancel it, you can retry with the same log.

In **Diagnostics**, check the risk and rollback instructions before selecting up to six recovery steps. Review the plan before running it. Termian rechecks each target and stops on failure. Compare the summaries before and after recovery. **Review with AI** puts the results in the message field. Edit the text before sending.

On desktop, **MCP** lets you copy the selected summary or share it for 15 minutes. To read it from a local MCP client, configure the desktop executable as a stdio server with the argument `--mcp-server`. Its only tool is `termian_snapshot`. **Revoke access** deletes the shared file.

### Other tools

- On desktop, open **Tunnels** to set up port forwarding over a matching open SSH or SFTP connection. The terminal panel can start Chrome or Edge with a temporary profile through SOCKS5. Remote Firefox needs Linux, Xpra HTML5 and SSH socket forwarding. Open **New Tab > Network Diagnostics** to check connectivity. You can split terminal tabs and record command macros. The terminal status bar has shortcuts to **Snippets** and **Shell history**.
- On Android, **Network Diagnostics** in **Sessions** or **New Tab** can resolve a hostname, ping a host or test a TCP port.
- For RDP or VNC, choose the protocol in the host editor. Check an unfamiliar RDP certificate fingerprint with the administrator before accepting it.

See the [project specification](spec.md) for protocol limits, storage formats and security settings.

## Screenshots

The hosts, files and command output are fictional. The RDP tab shows a simulated Windows desktop. Select a screenshot to view it at full size.

<table>
  <tr>
    <td align="center"><a href="assets/screenshots/servers.webp"><img src="assets/screenshots/servers.webp" alt="Production and staging hosts in the Vault" width="420"></a><br>Servers</td>
    <td align="center"><a href="assets/screenshots/host-editor.webp"><img src="assets/screenshots/host-editor.webp" alt="SSH host settings with address, port and credentials" width="420"></a><br>Host Details</td>
  </tr>
  <tr>
    <td align="center"><a href="assets/screenshots/terminal.webp"><img src="assets/screenshots/terminal.webp" alt="Two SSH sessions side by side" width="420"></a><br>Split terminal</td>
    <td align="center"><a href="assets/screenshots/panel.webp"><img src="assets/screenshots/panel.webp" alt="Terminal output with search and quick actions" width="420"></a><br>Terminal side panel</td>
  </tr>
  <tr>
    <td align="center"><a href="assets/screenshots/rdp.webp"><img src="assets/screenshots/rdp.webp" alt="RDP tab with the keyboard controls above a simulated Windows desktop" width="420"></a><br>RDP</td>
    <td align="center"><a href="assets/screenshots/sftp.webp"><img src="assets/screenshots/sftp.webp" alt="Local files on the left and remote files with permissions on the right" width="420"></a><br>SFTP</td>
  </tr>
  <tr>
    <td align="center"><a href="assets/screenshots/sync.webp"><img src="assets/screenshots/sync.webp" alt="Server sync and session log settings" width="420"></a><br>Sync settings</td>
    <td align="center"><a href="assets/screenshots/updates.webp"><img src="assets/screenshots/updates.webp" alt="Release channel and automatic update settings" width="420"></a><br>Update channels</td>
  </tr>
</table>

## Build from source

```bash
git clone https://github.com/hahatulk/termian.git
cd termian
```

### Desktop

Install Rust and CMake 3.21 or later. Use stable Rust on macOS and Windows. On Linux, use Rust 1.99.1.

- macOS: install Xcode Command Line Tools and check that `perl` and `make` are on `PATH`. Run `brew install openssl@3 json-c libusb krb5`, then `export MACOSX_DEPLOYMENT_TARGET=11.0`.
- Windows x64: install MSVC with C++ tools, the Windows SDK and Strawberry Perl. If another Perl comes first on `PATH`, set `OPENSSL_SRC_PERL` to Strawberry Perl's `perl.exe`. Set `VCPKG_ROOT` to the vcpkg directory and run `vcpkg install --triplet x64-windows-static-md openssl zlib json-c libusb`.
- Ubuntu: install the Linux dependencies from the [build workflow](.github/workflows/release.yml). Run `rustup toolchain install 1.99.1` and `rustup override set 1.99.1` in the checkout.

Build the remote desktop viewer and start the client from the repository root:

```bash
cmake -P remote-desktop/freerdp.cmake
cargo build --locked --manifest-path remote-desktop/Cargo.toml --target-dir target
cargo run --locked --bin termian-native
```

The [CMake script](remote-desktop/freerdp.cmake) downloads FreeRDP, verifies the archive and installs the libraries under `target/freerdp`. Repeat the CMake step when the script changes or the libraries are missing.

Cargo builds OpenVPN 3 Core, OpenSSL 3 and LZ4 from source through `openvpn-rust-bindings`. WireGuard uses `boringtun` 0.7.1. The desktop build needs a C++17 compiler and Perl.

The macOS client embeds the VPN helper at build time. For a release with the optional system extension, build `termian-vpn` beside the client with `cargo build --release --locked --features macos-vpn-provider --bin termian-vpn`. The [packaging script](scripts/package-macos.sh) needs Developer ID signing and two Base64-encoded provisioning profiles: `APPLE_APP_PROVISION_PROFILE` for `app.termian.desktop` and `APPLE_VPN_PROVISION_PROFILE` for `app.termian.desktop.vpn`. Enable Network Extensions on both App IDs and System Extension installation on the app. Omit both variables to package the client with the helper only.

### Android

On macOS or x86_64 Linux, install JDK 21, Python 3, CMake 3.21 or later, `make`, Perl, `zip`, the Android SDK command-line tools and stable Rust through `rustup`. Set `ANDROID_SDK_ROOT` to your SDK directory. From the repository root, run:

```bash
sdkmanager --install 'platforms;android-37.0' 'build-tools;37.0.0' 'ndk;28.2.13676358'
rustup target add aarch64-linux-android x86_64-linux-android
./scripts/build-android.sh
```

The [build script](scripts/build-android.sh) downloads and checks the SHA-256 digests of the [FreeRDP](remote-desktop/freerdp.cmake), [OpenSSL and json-c](remote-desktop/android.cmake) sources. It builds static libraries for both architectures and writes `dist/android/termian-debug.apk`.

Android uses the built-in RDP and VNC viewer. Separate desktop windows, the multi-session grid, physical monitor selection, USB and smart card redirection, image clipboard sharing, serial ports, local servers and the stdio MCP server are unavailable on Android.

## Get help

Search [GitHub Issues](https://github.com/hahatulk/termian/issues) or open an issue with your operating system, Termian version, steps to reproduce and the error message. Remove credentials, host addresses and private session data before posting.

## Contributing

[@hahatulk](https://github.com/hahatulk) maintains Termian with [project contributors](https://github.com/hahatulk/termian/graphs/contributors). Read the [development rules](AGENTS.md), run `cargo test --locked` from the repository root and submit a pull request. For server changes, follow the [server test instructions](cloud-sync-server/README.md#contributing).

## License

Termian uses the [MIT license](LICENSE).

The desktop client uses OpenVPN 3 Core and [openvpn-rust-bindings](https://github.com/SalahaldinBilal/openvpn-rust-bindings) under the Mozilla Public License 2.0. The source for both is in the `openvpn-rust-bindings` 0.1.0 package on crates.io, with Core in `vendor/openvpn3`.

The country flags use [flag-icons](assets/country/FlagIcons-LICENSE.txt). The IP ranges come from [ip-location-db](https://github.com/sapics/ip-location-db) (`server-country`, PDDL).
