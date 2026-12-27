Name:           termian
Version:        %{termian_version}
Release:        1
Summary:        SSH and SFTP client
License:        MIT
URL:            https://github.com/hahatulk/termian
Source0:        termian
Source1:        termian-remote-desktop
Source2:        termian.desktop
Source3:        termian.png
Source4:        LICENSE
Requires:       libvulkan.so.1()(64bit)
Requires:       libEGL.so.1()(64bit)
Requires:       libGL.so.1()(64bit)
Recommends:     gnome-keyring
Recommends:     iproute
Recommends:     iputils
Recommends:     traceroute

%description
Termian is a desktop SSH and SFTP client with RDP and VNC support.

%install
install -Dm755 "%{SOURCE0}" "%{buildroot}%{_bindir}/termian"
install -Dm755 "%{SOURCE1}" "%{buildroot}%{_bindir}/termian-remote-desktop"
install -Dm644 "%{SOURCE2}" "%{buildroot}%{_datadir}/applications/termian.desktop"
install -Dm644 "%{SOURCE3}" "%{buildroot}%{_datadir}/icons/hicolor/256x256/apps/termian.png"
install -Dm644 "%{SOURCE4}" "%{buildroot}%{_licensedir}/%{name}/LICENSE"

%files
%{_bindir}/termian
%{_bindir}/termian-remote-desktop
%{_datadir}/applications/termian.desktop
%{_datadir}/icons/hicolor/256x256/apps/termian.png
%license %{_licensedir}/%{name}/LICENSE
