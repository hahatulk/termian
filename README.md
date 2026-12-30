# Termian

Termian is a Rust client for SSH sessions and SFTP transfers on macOS, Windows, Linux, and Android.

## Overview

- Split terminal tabs, saved snippets, and per-host startup commands.
- In a local SFTP panel on macOS or Windows, click Drives to browse mounted drives and folders, or type a full folder path in the address bar and press Enter.
- Local, remote, and dynamic port forwarding.
- Encrypted Vaults for hosts and credentials, encrypted session logs with bookmarks, and optional [self-hosted sync](cloud-sync-server/README.md).

### SSH sessions (desktop)

In Hosts, choose Import SSH Config to import named `Host` entries. The importer accepts `HostName`, `Port`, `User`, `ProxyJump`, `ForwardAgent` and `IdentityFile`. Review the host settings before connecting. The importer rejects `Include`, `Match` and `ProxyCommand`. Enter up to eight comma-separated jump hosts as `[user@]host[:port]`. The SSH proxy field accepts HTTP CONNECT or SOCKS5 without authentication. The proxy applies to the first hop.

In Port Forwarding, open the host list and type part of a name, address or tag to filter SSH hosts. Click a host or press Enter to select the first match. Esc closes the list.

Keepalive defaults to 20 seconds. Set it to 0 to disable it. After a direct SSH connection fails, Retry with OpenSSH (terminal only) starts the system client without loading its SSH config. Enter credentials at the terminal prompt.

Open SSH Explorer in the title bar to browse directories and edit text files beside the terminal. Both side panels use a dark tint of the terminal background. The terminal keeps its own colors. Refresh and Close are in the header. Hover over the path to see the full directory name. With shell integration enabled, the tree follows directory changes in that pane. The separate SFTP tab stays where you left it. Transfers restores unfinished copies from an encrypted queue for the current Vault. Reconnect both endpoints for a server-to-server copy. Restart transfer asks for confirmation and copies from the beginning.

Hold Ctrl+Shift+H for command history or Ctrl+Shift+P for saved passwords. Select a password only at a prompt with echo disabled. Termian pastes it into the active SSH pane without pressing Enter. In the Terminal side panel, Measure CPU (Linux) reads two samples from the server's `/proc/stat` one second apart.

### File Clients (desktop)

Open New Tab > File Clients. Install the helper for your protocol on `PATH`:

- SCP uses OpenSSH `scp -O` in batch mode. Verify the host key in OpenSSH first and configure key authentication. Enter a host or `user@host` and an absolute remote file path.
- FTP, explicit FTPS, implicit FTPS, SMB and S3 use `rclone`. Configure a remote with `rclone config`, choose the protocol and click Load remotes. Plain FTP sends credentials and files without encryption.
- NFS uses `nfs-ls` and `nfs-cp` from libnfs. Enter the server and export as an `nfs://` URL.

Select a local file and the remote path for a single upload or download. Uploads can replace remote files. Downloads require a new name on a filesystem that supports hard links.

### Network diagnostics

Open New Tab → Network Diagnostics on desktop. In Topology, click Discover to read local interfaces, gateways, configured DNS servers and the IPv4/IPv6 neighbour tables. Drag the graph to rotate it and scroll to zoom. Resolve names uses the system resolver. Export XLSX saves the node names, addresses, interfaces and states. If this computer shares a network, select Include local DHCP leases before Discover to add clients from macOS bootpd or Linux dnsmasq. Import DHCP leases reads a lease file from either server on any desktop. A lease does not prove that a device is online. Discover replaces the current graph, including imported addresses. Filter by interface, IP, name or state. Hover over a point for details. The discovery step skips tunnel neighbours and suppresses groups of addresses that share one link-layer address.

Traceroute displays numbered hops and timeouts. Loading the route map is optional: it sends public hop IPs to `ipwho.is` and requests OpenStreetMap tiles. The red line joins consecutive hops with known coordinates. Windows uses WebView2; Linux and macOS draw the map natively. Linux needs `ip` for neighbour discovery, `ping` for the monitor and `traceroute` for route tracing.

Ping monitor keeps the last 600 samples per host for up to eight hosts and exports them to CSV. Ping and traceroute can use IPv4 or IPv6; for link-local IPv6, include the interface zone. TCP ports checks the selected ports on one host. Wake-on-LAN sends a magic packet to the MAC address and UDP destination you enter. Error logs shows recent terminal, SFTP and diagnostic errors held in memory. Filter or sort the list, then select text in the detail view to copy it. In narrow windows, the topology, traceroute and log controls wrap onto another line.

### Code & Text Editor

In either desktop SFTP panel, select one file and choose Actions → Code & Text Editor. The editor opens local and remote UTF-8 files up to 1 MiB. Use Ctrl+F (Command+F on macOS) for Find & Replace. Enable Regex to use capture groups in replacements (`$1`, `${name}`). JSON and XML formatting, replacements and typing can be undone before or after saving.

Remote reads and saves use the current SSH connection. Choose Read using or Reload using to read as the SSH user or with `sudo` or `doas`. Reloading prompts before discarding edits. Save uses the current access method. Choose Save using to write with a different method. This requires a Unix host with a standalone OpenSSH SFTP server and an existing policy that permits its non-interactive use. The editor does not prompt for an administrator password or change the file's permissions. Elevated paths are absolute paths on the host, including when the ordinary SFTP session is chrooted.

Before an elevated write, Termian checks the original content and stores a mode `0600` backup beside the file. It removes the backup after a confirmed write or successful rollback. If the SSH connection drops during the write, inspect the target and the `.termian-backup-` file in the same directory before retrying.

### Remote Desktop

In Vaults > Hosts, click New Host and choose RDP or VNC. To change the protocol of a saved host, open its editor and select SSH, RDP or VNC above the address. Enter the address and credentials. RDP defaults to port 3389 and VNC to 5900. Click the saved host card to connect in a viewer window. For RDP, expand Advanced to choose the display mode and audio output. RDP shares the clipboard by default. To turn it off for a session, clear Share clipboard in Advanced before clicking Connect. VNC shares only text and starts with sharing off. Click Connect to start the session. Connection errors appear above Connect. For encrypted VNC, select direct TLS or VeNCrypt 0.2 with X509None, X509Vnc or X509Plain. Termian checks the certificate and hostname. Use an SSH tunnel for unencrypted VNC.

In the RDP host editor, choose Resolution below Port. Select a fixed size or choose Custom and enter the width and height in pixels. Termian saves this size for the host and requests it for each logical monitor. New hosts and hosts without a saved resolution use Full HD (1920 × 1080). Physical displays use their local dimensions.

For a desktop with one logical monitor, choose Auto to request the window size in pixels. If the server supports display control, Termian adjusts the remote resolution when you resize the window or open the on-screen keyboard. Otherwise, the viewer scales the desktop to fit. Auto is unavailable for RemoteApp.

Termian uses the FreeRDP 3.35.0 client library. Click an RDP host or Connect to open a full-screen session in Termian. Press Esc to cancel while connecting. Certificate prompts appear in the session window. Use Ctrl+Alt+Enter (Control+Option+Return on macOS) to switch between full screen and a window. Click Disconnect at the left of the RDP toolbar to close just that session in either mode. Input recording controls are available in windowed mode.

Open another RDP host from the Hosts list to keep both sessions running. Click "Combine windows" in any RDP window to see all live desktops in an even grid. Click "Focus" on a tile to control that desktop in the whole window. "Back to grid" restores the layout. These controls scale the image locally without changing the remote resolution. "Separate windows" returns each session to its own window without reconnecting.

In RDP and VNC, use the top bar to switch between local characters (Mac characters on macOS) and Direct keys. In Direct keys mode, Termian sends key presses and releases, including Shift. The remote keyboard layout determines which characters appear. Choose On-screen keyboard for a Windows keyboard with a number pad. Click one or more modifier keys, then click the other key in the shortcut. Click a selected modifier again to release it. A green dot inside Caps or Num indicates that Caps Lock or Num Lock is on. RDP also updates these indicators from the server. In VNC they track toggles sent from the viewer.

In the active RDP desktop, Ctrl+C copies text or an image to your device. Ctrl+V pastes text, an image or up to 128 local files from your device into Windows. On macOS, Command+C and Command+V work too. Both keyboard modes use the local clipboard only when you paste into Windows. For files, open the destination folder in Windows Explorer before pasting. Use folder sharing for directories.

To upload a file over RDP, click Upload file and choose a file. Open the destination folder in Windows Explorer and click Paste file. After the copy finishes, click Stop sharing. The remote computer can read files you paste or upload until you click Stop sharing, replace the shared clipboard contents or disconnect. The server must allow file clipboard redirection. Upload file works even with Share clipboard off.

To reuse RDP credentials, open Keychain, click the arrow next to KEY and choose New Identity > RDP. Enter the username, optional domain and password. In the host editor, click Username under Credentials to see RDP identities. Type a label or username to filter the list. Click the selected identity to replace it or click the cross to enter credentials manually. SSH hosts show only SSH identities.

For RDP password sign-in, copy the full `DOMAIN\user` name from Windows Remote Desktop Connection into Username and leave Domain empty. You can also enter the username and domain separately. If you paste `DOMAIN\user` into Domain, Termian uses the domain part and checks that the username matches. If Username is empty, Termian uses the pasted username. For a local account, the domain can be the remote computer name. If Windows rejects the sign-in with `0xc000006d`, check these fields before retrying.

If the Termian viewer reports an unknown RDP certificate issuer, check its SHA-256 fingerprint with the administrator. Click Cancel if it does not match. "Ignore and connect once" accepts the displayed certificate for this connection. For a valid self-signed certificate, select "Remember this certificate for this host" before connecting to save the fingerprint on this device for the same Vault, host, address and port. If the server presents a different self-signed certificate, Termian shows both fingerprints and asks again.

To share a writable folder, click "Share folder (read/write)" in Advanced before connecting or on the top bar during an RDP session. The remote computer can read, change and delete files in that folder. Use "Change folder" or "Stop sharing folder" without disconnecting. Folder access ends when the session closes. The server must allow drive redirection.

To redirect a local USB device to the remote computer, open USB devices on the RDP top bar and click Connect next to the device. Click Refresh after plugging in a device. Click Disconnect to return it to the local computer. The list shows local devices even when the RDP USB channel is closed. If Connect is disabled, check that the server supports USB redirection. On a Windows host, the [Do not allow supported Plug and Play device redirection](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver#ts_client_pnp) policy must be disabled to allow redirection on current versions. Reconnect after a policy change. The local account needs access to the device. Unmount USB drives locally before redirecting them. To share files on a mounted drive, use folder sharing instead.

Smart-card sign-in uses the Windows certificate store. Choose up to four logical monitors in a row or select physical displays in their current layout. The selected displays must touch along their edges. The viewer shows the combined desktop in one window.

To open a published program in the viewer, choose RemoteApp and enter the program, arguments and working directory. Camera redirection is unavailable in this build.

### Local servers (desktop)

Open New Tab > Local Servers, choose a protocol, set its port and start the server. Protocols appear on the left in a wide window and across the top in a narrow one. Listeners use IPv4 loopback by default. SSH, SFTP and FTP can listen on a selected private or link-local IPv4 address. FTP shares a folder read-only in passive mode. Use the `termian` account. Telnet accepts a password on loopback and opens a shell as the current OS user. FTP and Telnet send passwords and data without encryption. Closing the server window stops its listeners. SSH grants an interactive shell as the current OS user. SSH and SFTP require a server host key and the authorized client's public key; the login name is `termian`. For an encrypted OpenSSH host key, enter its passphrase before starting the server. Enter it again on the next start. Leave the field empty for an unencrypted key. Once the server is listening, Local Servers shows the SHA-256 fingerprints of its host key and the authorized client key. Compare the server fingerprint with the one in the client before accepting the host key. For SFTP, select Allow new files and folders before startup to let the client create subfolders and upload files under new names. Existing entries cannot be overwritten. For TFTP, select Allow uploads of new files to receive files in an existing folder. TFTP uses octet mode and accepts files up to 33,553,919 bytes. The destination filesystem must support hard links: the server publishes the file under its requested name after receiving the final block. HTTP and NFSv3 share a folder read-only. To browse the HTTP share in a browser, select Allow folder browsing before starting the server, then click Copy folder URL. The page lists files and subfolders, including hidden files. With browsing off, downloads require the file URL. For an unchanged file, an HTTP client can resume an interrupted download with a single byte range. The server advertises `Accept-Ranges: bytes` and returns `206 Partial Content` for the requested bytes. If the file changed, download it again from the start. VNC shares one display in view-only mode by default. On macOS, grant Accessibility permission and enable Allow remote keyboard and mouse for the current server run. It uses the primary display by default. To share another monitor, click Refresh displays and select it before starting the server. Stop the server to change displays. Its transport is unencrypted.

### Terminal macros (desktop)

With shell integration active, choose Record command macro at an empty shell prompt in the Terminal side panel. Enter the commands, then choose Finish recording. Choose Review recorded commands to see the sequence without running it. After recording, use Remove from macro to skip a command in future replays. Removing the last command clears the macro. Replay macro runs the remaining commands in the same pane, waiting for the prompt between commands. The side panel shows the current command number and the total. If a command fails, replay stops and shows its number and exit code. If the shell does not confirm the command or its exit status, replay stops without advancing. Stop replay cancels the remaining commands and sends Ctrl+C. A recording holds up to 128 single-line commands in memory. It does not record interactive program keystrokes or login answers. Starting a recording replaces the previous one; disconnecting clears the in-memory copy. Save a macro to keep an encrypted copy on this device for the same Vault and host. Assign Replay terminal macro in Settings > Shortcuts. Schedule a single replay in 1, 5 or 30 minutes. The session must still be ready and the Vault unlocked and active.

In the RDP or VNC viewer, input recording captures keyboard and mouse events in memory. Do not enter passwords while recording. Replay requires the recorded desktop size. Press Escape to stop.

### Terminal AI assistant

Open the AI assistant tab on desktop or tap AI in a connected Android terminal. Enable the assistant for the current session. Open the Model provider list to select OpenAI Chat, OpenAI Responses, Anthropic Messages, Gemini GenerateContent, OpenCode Free or Kilo Free. The free providers check their model lists before each request. MultiTool and Abliterated models are excluded. For an API provider, enter its API key and check the API base URL. Enter the model ID manually or click Load model list. This requests model IDs from the selected server without sending your question or terminal text. Type part of an ID in the Model field to filter the results, then select a model. Changing the address cancels any pending request and clears the old model ID, API key and open chats in the pane. Selecting a server sends no request. HTTP is allowed on loopback; remote endpoints require HTTPS. Enabling the assistant sends nothing.

Codex, Claude OAuth, Antigravity, Google AI Ultra and Devin connect directly from the computer or Android device. The SSH host does not receive the chat. Codex is selected by default. For Codex and Claude OAuth, click Log in through browser and sign in on the same device. You do not need an API key. After login, select a model from the list or enter its ID. Google AI Ultra and Devin use built-in lists. For Antigravity and Google AI Ultra, enter the Google OAuth client secret first, or enter your own desktop OAuth client ID and secret as `client_id:client_secret`. For Devin, click Log in with the token field empty, paste the sign-in token from Windsurf, then click Log in again. Use a direct Devin model ID. Termian saves one account per subscription provider in encrypted local storage for the current Vault. Select the same provider to reuse the account. Termian refreshes expiring access tokens before requests when the provider issues a refresh token. Log out removes the saved account and clears open chats in that pane. The Message field supports scrolling, Page Up, Page Down, Enter to send and Shift+Enter for a new line.

Use Add recent terminal output to put up to 128 lines (16 KiB) in the draft. Check the masked text for secrets before sending. You can also add selected text. The assistant does not receive a live feed of the terminal.

On Android, use the plus beside the message to add terminal text or read server files over SFTP. Tap the chat title to rename, switch, save or reopen a chat. The arrow beside the message opens a preview before sending. When the model proposes a command, return to an empty Bash, Zsh or Fish prompt on the server or the Android local shell. Confirm Enable shell integration, then review and confirm Run this command. This targets the selected terminal even when broadcast is on. Check the exit code and masked output. Tap Send result and continue to share that output. Review proposed file edits separately before applying them.

### Desktop chat controls

The Codex, Claude and Grok CLI buttons open the corresponding installed program in a separate local terminal without sending the chat or terminal selection.

Click New chat to start a separate conversation in the same terminal pane. Click the current chat name to switch chats or choose Rename. Press Enter to save the name or Esc to cancel. Each chat has its own history, draft, attachments, command output and proposed file edit. Chats share the terminal session and model settings. Wait for any file operation, request or assistant command to finish before switching chats. Clear chat clears only the current conversation. Open chats stay in memory until you disable the assistant, disconnect or change the API address or key.

Click the current chat name and choose Save a copy to keep a conversation between sessions. Each copy is encrypted on this device with the Vault key and excluded from cloud sync. It includes completed messages, sent file contents, shared command output and reported exit codes. Review the conversation for secrets before saving.

To keep one copy up to date, click the chat name and enable Autosave this chat. Autosave is off by default for each new or reopened chat. Enabling it saves the completed conversation immediately, or waits for the first reply in an empty chat. If you opened a saved chat, autosave updates that copy. Otherwise it updates the most recent copy you saved from this chat or creates one. Completed replies, chat renames and command exit codes update the same copy. Save a copy still creates a separate snapshot. Turning off autosave leaves the saved copy on disk. If another pane changes or deletes the copy, autosave stops on the next update. Reopen the current version or save your conversation separately.

To continue, enable the assistant and configure the model first. Click the chat name → Saved chats and select a copy by name and date. Type in Search chats and messages to filter copies by title, question or reply. Search ignores case and treats punctuation literally. Click a matching excerpt to jump to that message, or press Enter to open the first result. Esc closes the list. Search runs on this device. The list is separate for each Vault and host. Local terminals share a list within a Vault. Opening a copy creates a new chat without contacting the model. Your next message includes the restored history. Earlier command approvals, file edits and undo actions do not carry over. To remove a copy from disk, choose Delete in Saved chats and confirm. Clearing an open chat leaves saved copies on disk.

If the server streams a reply, text appears as it arrives. Cancel request discards the partial reply and keeps your draft. Only completed replies enter the chat history and show actions for commands or files. Termian formats headings, bullet lists, bold text, inline code and fenced code blocks after the reply finishes. Click Copy code to copy one block without the surrounding backticks.

In an SSH chat, click Attach file → Browse server files to open your SFTP home folder. Open a folder, go up one level or refresh the listing. Click a file to preview it as an attachment. You can also enter an absolute path and click Read via SFTP, or choose a local UTF-8 text file. If the assistant requests a folder, click Review server folder. Add this page to message puts the folder path and up to 12 names into the draft without reading the files. Review the draft before sending. The server must support SFTP. Attach up to 8 UTF-8 files per message, totaling at most 1 MiB. Choose local files accepts multiple selections. To mix local and server files, click Attach file again and add each server file via SFTP. Hover over an attachment to check its path. Remove drops just that file from the draft. Review the masked text before sending. Sent files remain in the chat context until you clear it. Enter sends a message and Shift+Enter inserts a new line.

To request edits, attach all target files to the same message. The assistant can propose up to 32 replacements per file. Termian checks each section against the original attachment and rejects the set if sections overlap or a match is ambiguous. Review the comparisons in line order under each file path. Apply file edit or Discard edit affects all sections of that file. Termian checks the original file hash before writing with your current permissions. If a file changed, finish reviewing the other edits, then attach the current version and request the edit again. A new reply replaces pending proposals.

To undo a saved edit, find the reply where you applied it and click Undo file edit next to the file path. This restores all sections changed by that reply in the selected local or SFTP file, even after later messages. Termian checks that the file still matches the saved version before restoring the original content. If you applied several edits to the same file, undo the newest one first. Clearing the chat removes its undo history.

Use Preview masked message to inspect the question and any terminal selection as they will be sent. The preview updates as you edit and does not contact the server. Check for remaining secrets, then click Send message. Follow-up messages include earlier questions, replies and reported exit codes of approved commands from the current chat. In an SSH pane, the command runs on the connected host. After a confirmed command finishes, review up to 16 KiB of masked output and click Send result and continue to share it with the model. This sends the result separately from any draft or attachment. To share other output, click Add terminal selection. If the model requests a server file, check the absolute path and click Read file for review. Check the masked attachment before sending it. A suggested single-line command in a fenced `sh` block has a separate Run this command button at an empty shell prompt with shell integration active. Review the displayed command before running it. Interrupt command sends Ctrl+C to the terminal and stays available if you disable the assistant while the command is running. The panel shows the exit code reported by the shell for that command. If the prompt returns without a matching code, the result is unknown. Disabling the assistant or disconnecting also clears the model settings.

## Installation

Download a package from [GitHub Releases](https://github.com/hahatulk/termian/releases):

- macOS Apple Silicon: `.dmg`. The app includes the RDP libraries and needs no Homebrew packages at runtime.
- Windows x64: `-setup.exe` or the portable `.exe`.
- Android 8 or later: `.apk`.

The Linux x86_64 release workflow builds an RPM and an AppImage for manual installation. Linux needs a running Secret Service provider for the Vault. Make the AppImage executable before running it. Without FUSE, use `--appimage-extract-and-run`.

### Desktop from source

Install CMake 3.21 or later and stable Rust. On Linux, install Rust 1.99.1 with `rustup toolchain install 1.99.1` and use `cargo +1.99.1` for the commands below. The Linux build of `screenshots` 0.8.10 fails with Rust 1.100. On macOS, install the Xcode Command Line Tools and run `export MACOSX_DEPLOYMENT_TARGET=11.0`. On Windows, install MSVC and the Windows SDK.

Install the FreeRDP build dependencies before building the viewer:

- macOS: `brew install openssl@3 json-c libusb krb5`.
- Ubuntu: `sudo apt install libasound2-dev libssl-dev libkrb5-dev libjson-c-dev libusb-1.0-0-dev libicu-dev zlib1g-dev pkg-config`.
- Windows x64: set `VCPKG_ROOT` to the vcpkg installation directory and run `vcpkg install --triplet x64-windows-static-md openssl zlib json-c libusb`.

The CMake command downloads the pinned FreeRDP source archive, verifies its SHA-256 digest and installs the libraries under `target/freerdp`. Run it once per checkout, after changes to `remote-desktop/freerdp.cmake` or if `target/freerdp/include/urbdrc` is missing.

```bash
git clone https://github.com/hahatulk/termian.git
cd termian
cmake -P remote-desktop/freerdp.cmake
cargo build --locked --manifest-path remote-desktop/Cargo.toml --target-dir target
cargo run --locked --bin termian-native
```

### Android from source

On macOS or x86_64 Linux, install JDK 21, Python 3, `zip`, the Android SDK command-line tools, and stable Rust through `rustup`. Set `ANDROID_SDK_ROOT` to your SDK directory, then run from the repository root:

```bash
sdkmanager --install 'platforms;android-37.0' 'build-tools;37.0.0' 'ndk;28.2.13676358'
rustup target add aarch64-linux-android x86_64-linux-android
./scripts/build-android.sh
```

The debug APK is `dist/android/termian-debug.apk`.

## Usage

In Vaults, open Hosts and add a host. Enter an SSH server address, a username, and a password or key. On Android, tap "Save". Select the host to connect, then run `pwd` in the terminal.

Use the mouse wheel, trackpad or an Android swipe to scroll terminal history. In full-screen programs such as GNU nano, scrolling moves through the file. Hold Shift to keep scrolling local to the terminal.

On Android, tap the search icon or press Ctrl+Shift+F to find text in the active terminal or an open log. Long-press a word and drag to select text. Use the tab strip to switch sessions. At 720 dp and wider, AI opens beside the terminal. On a phone it uses the full content area. Closing the chat returns to the same session.

Android can create and edit SSH, RDP and VNC hosts. Select the protocol above the address. RDP and VNC sessions require the desktop viewer.

When desktop terminal suggestions appear, Enter runs what you typed. Press Tab to select the first suggestion and Tab again to cycle through the list. Press Enter to insert the selected command, then Enter again to run it. Esc dismisses the list. Multiline suggestions require bracketed paste support in the shell.

To run `pwd` after login, enter it in the host's "Startup Command" field under SSH. Middle-click a desktop terminal tab to close it and disconnect its sessions. Release the mouse button to copy selected terminal text. After copying, the desktop client clears the selection and shows "Copied!" in the upper-right corner.

## Configuration

Settings > Language has English, Russian, German, Spanish, French and Simplified Chinese. The choice is local to the device. The certificate prompt in the Termian RDP viewer uses the selected language. Some other viewer controls use English.

Set the server address, access token, and encryption password in Settings → Account to sync your Vaults through a [server you host](cloud-sync-server/README.md). On Android, tap the current Vault name in the navigation drawer to see local and cloud Vaults. Selecting a cloud Vault for the first time downloads its records. From Settings → Terminal, choose the theme and text size. Those preferences apply to all Vaults on the device.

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

## Contributing

Report bugs in [GitHub Issues](https://github.com/hahatulk/termian/issues) or submit a pull request. Run `cargo test --locked` from the repository root before submitting code changes.

## License

[MIT](LICENSE)
