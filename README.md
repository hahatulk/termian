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

1. Open **Servers** and select **New Host**. On Android, tap **+** and choose **Host**.
2. Enter the server address, username and password or SSH key. The desktop editor saves changes automatically. On Android, tap **Save**.
3. In the desktop list, double-click the host or select it and click **SSH** in the details panel. In grid view, in narrow windows and on Android, select the host once. Before trusting a new host key, compare its fingerprint with the one from your server administrator.
4. Run `pwd` to check the remote working directory.

Use the path above the host cards to return to a parent group or **All hosts**. On Android, search by name, address or group. Tap the filter beside the search field to sort servers or switch views. Tap a group to open its subgroups or fold its server list. Long-press a group or server for actions.

On desktop, use `Tab` and `Shift+Tab` to move between controls. A thin outline shows which control has keyboard focus.

On desktop, click the dot at the bottom right of a host icon to check reachability. Green means the host replied or its local SSH port accepted a connection. Red means the check failed. The flag at the bottom left comes from a local IP database. On Android, choose **Ping** from the host menu to resolve a hostname. A flag can appear even if the host blocks ping. Private addresses have no flag.

To import named `Host` entries from an SSH config file, select **Import** in the desktop Servers toolbar or **+ > Import SSH config** on Android. Review the imported settings before connecting. The importer rejects `Include`, `Match` and `ProxyCommand`.

### Organize hosts

On desktop, click the bookmark on a card to add a favorite. **Favorites** and **Connected** can be combined with a group name or tags. Drag a host onto a folder to move it. Drop it on another host to set the order. Drag a folder onto another folder to nest it, or onto its handle to reorder it. Press Ctrl+Z within 12 seconds to undo a move, rename, tag change or deletion after closing the editor.

On Android, tap the bookmark on a server card. The filter menu has **Favorites**, **Connected** and sort options for address, CPU, RAM and disk. Long-press a server and choose **Move** to pick a group and position. For a group, open its editor and tap **Move**. Tap **Undo** beside the search field within 12 seconds to undo a move, rename, tag change or deletion.

Host Details lets you set the environment, hardware, icon and country. Select a saved **Jump Host** to use that server's SSH credentials. Enable **Resume via tmux** before connecting if the server has tmux and you want to return to a running task after a network interruption.

Right-click a host to choose a protocol and port for one connection. Telnet and Raw TCP send unencrypted traffic. RDP and VNC open in tabs. Choose **Separate window** to combine multiple RDP sessions in a grid or record input.

In a desktop RDP tab, open **File transfer** to upload a file or share a folder with read/write access. Select **USB devices** to connect or disconnect a device. These controls appear above the remote desktop when the session starts.

On Android, tap an RDP or VNC card to connect. Long-press it and choose **Connection settings** for a single session. Use **New Tab > Quick Connect** for SSH, RDP, VNC, TCP or Telnet. Choose **Import RDP file** to review a `.rdp` profile before connecting. The RDP form for Quick Connect can export a profile without passwords.

Tap to click, hold to right-click, drag to move an item or pinch to zoom. The actions menu has the system keyboard, input recording and replay. In RDP, **Touch** sends touch events to the server. **Upload file** and **Share a folder copy** use the Android file picker. Edits on the server affect the temporary copy. Before disconnecting, choose **Stop sharing folder**, then **Save folder copy** and select a destination without a `Termian` subfolder.

RDP tabs start in **Direct** mode. Windows receives key presses, repeats and releases and uses its own keyboard layout. Select **Mac** on macOS or **Local** on other systems to type with your local layout. Switch modes on the toolbar or, in a narrow tab, under **Keyboard**.

In RDP or VNC, click the target field and select **Paste text** on the toolbar. In a narrow tab, use the clipboard icon or open **Keyboard** and select **Paste text**. Termian types up to 64 KiB from your local clipboard, even when clipboard sharing is off. Each line break presses Enter. Wait for Termian to finish typing before you press another key. The on-screen keyboard opens below the desktop, which shrinks to fit.

Click **Full screen** at the right of the toolbar or press Ctrl+Alt+Enter. The toolbar stays above the remote desktop in full screen. Click the remote desktop to send Ctrl+C, Ctrl+V or Alt+Tab. On macOS, Command+C and Command+V work too. Turn on **Share clipboard** to copy between computers. If the local system intercepts Alt+Tab, click **Alt+Tab** on the toolbar. **Keyboard** also has buttons for these shortcuts and Ctrl+Alt+Del.

### Use the terminal

Right-click a tab to pin it. Drag a tab onto another tab to reorder it, or onto a terminal pane to split the workspace. Middle-click closes a tab. Select **Restore SSH** within three seconds to reopen a live SSH tab.

On Android, long-press a tab to pin, move, rename or duplicate it. In **Workspace**, choose a second terminal and drag the divider to resize the panes. Use **Rotate split** to switch between rows and columns. **Output** shows traffic, zoom, snippets and command history. Enable shell integration at an empty prompt to copy recent output or record commands. Review the commands before replaying them. Tap a suggestion to complete a command without sending it.

On desktop, select **Output** below the terminal to open the side panel, **Snippets** for saved scripts or **Commands** for shell history. The session header has controls for splitting the terminal, switching to full screen and opening the tab menu. Click the three dots at the top left to open the application menu.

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
3. To pause sync for every Vault on this device, turn off **Enable server sync**. Turn it back on to reuse the saved credentials and hourly sync preference.

On desktop, the Sync action appears when the server is configured and sync is enabled. On an Android phone, tap **Sync** below the server list to set up a server, resume sync or check changes. To switch Vaults, select the current Vault name in the desktop Servers toolbar or open the menu at the top left on Android and select the Vault name.

### Ask the AI assistant

On desktop, select a live terminal, SFTP, RDP or VNC session, then click **Assistant** in the top bar. The button is disabled on tabs without an active connection. The chat opens on the right. Drag its left edge to resize it. Enable the assistant for the session. Use the sliders icon to choose a provider and sign in or enter an API key. Click the model name below the message field to search the provider's list or enter a model ID. Use the arrow keys and Enter to select a model. Esc closes the menu.

Termian remembers the last provider, model and Effort level for each Vault on this device. Enter API keys again in a new session. Each terminal pane has its own chats and drafts.

On desktop, use **+** beside the message to attach files, add terminal output or open server tools. Press Enter or click the up arrow to send the message immediately. Shift+Enter starts a new line. While a reply streams, you can type the next message or click the stop button. If you scroll up, the down arrow returns to the latest reply. Use the compose icon in the header to start another chat.

Termian saves completed conversations in encrypted files on this device, including sent attachments and shared command output. After restarting, reconnect to the host and enable the assistant. Select **Continue chat** to open the most recent saved conversation. Select the chat title to switch chats or turn off **Autosave this chat**. On Android, choose **Saved chats** in this menu to search the history for this connection or delete a copy. **Clear chat** clears the open conversation. Saved copies stay on the device.

On Android, open the menu at the top left and select **AI assistant**. Enable the assistant for this session and choose **API** to set the provider and model. You can ask a question without a connection. SFTP, RDP and VNC tabs have separate chats without shell access. Tap **+ > Local files** to select UTF-8 text files on your device. In SSH and SFTP, use **+ > Browse server files** to add files from the server. You can attach up to eight files per message, 1 MiB in total. Local attachments are read-only. You can review, apply and undo edits to server files.

For models that support **Effort**, select a level next to the model name or leave it on **Auto**. You can check the level before sending. The reply appears as it arrives. If the provider sends a reasoning summary, tap the timer to expand it. Termian keeps the summary out of saved chats and subsequent requests.

In an SSH session, **Collect summary** reads Linux metrics, container and service counts, error counts and project types. Choose what to include. Check your message and attachments for secrets before sending. On Android, **Review request** shows the masked conversation and attachments before you select **Send message**.

The assistant formats Markdown when a reply finishes. Scroll wide tables sideways. Copy one code block or the full reply.

In a terminal, each reply can propose up to five commands in an ordered checklist. On desktop, use the pencil to edit the next command. On Android, select **Review command** to edit it. Choose **Run** or **Skip**. Proposals expire after five minutes. To run commands in the current shell, enable shell integration and return to an empty prompt. In **Commands** mode over SSH, choose **Review command** and then **Run**. Each command in this mode runs in a separate SSH channel.

Check the exit code and masked output under each command. On desktop, expand **Output**. Termian keeps the first 16 KiB per command from the current shell. Separate SSH channels report stdout and stderr. Each result starts checked, even if the command failed. Uncheck any results you want to exclude. After the last step, choose **Send log** on desktop or **Send result and continue** on Android to send the checked results in order as one message. Your draft and attachments stay in the composer. If the request fails or you cancel it, you can retry with the same log.

In **Diagnostics**, check the risk and rollback instructions before selecting up to six recovery steps. Review the plan before running it. Termian rechecks each target and stops on failure. Compare the summaries before and after recovery. **Review with AI** puts the results in the message field. Edit the text before sending.

On desktop, **MCP** lets you copy the selected summary or share it for 15 minutes. To read it from a local MCP client, configure the desktop executable as a stdio server with the argument `--mcp-server`. Its only tool is `termian_snapshot`. **Revoke access** deletes the shared file.

### Other tools

- On desktop, open **Tunnels** to set up port forwarding over a matching open SSH or SFTP connection. The terminal panel can start Chrome or Edge with a temporary profile through SOCKS5. Remote Firefox needs Linux, Xpra HTML5 and SSH socket forwarding. Open **New Tab > Network Diagnostics** to check connectivity. You can split terminal tabs and record command macros. The terminal status bar has shortcuts to **Snippets** and **Shell history**.
- On Android, **New Tab > Network Diagnostics** can resolve a hostname, ping a host or test a TCP port.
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

[MIT](LICENSE)

The country flags use [flag-icons](assets/country/FlagIcons-LICENSE.txt). The IP ranges come from [ip-location-db](https://github.com/sapics/ip-location-db) (`server-country`, PDDL).
