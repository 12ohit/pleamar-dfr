Name:           pleamar-dfr
Version:        0.1.0
Release:        1%{?dist}
Summary:        Declarative MacBook Touch Bar customizer for Linux powered by Pleamar

License:        GPL-3.0-or-later
URL:            https://github.com/12ohit/pleamar-dfr
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo >= 1.85
BuildRequires:  rust >= 1.85
BuildRequires:  gcc-c++
BuildRequires:  pam-devel
BuildRequires:  pkgconfig(fontconfig)
BuildRequires:  pkgconfig(vulkan)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  systemd-rpm-macros

Requires:       fontconfig
Requires:       libxkbcommon
Requires:       pam-libs
Requires:       vulkan-loader
Requires:       wayland-libs
Recommends:     wireplumber
Recommends:     brightnessctl

%description
pleamar-dfr is a privilege-separated MacBook Touch Bar daemon for Linux
(Intel T1, Intel T2, and Apple Silicon Asahi) powered by Pleamar (.plm, Luau,
spring physics, and wgpu SDF rendering) over direct DRM/KMS scanout.

%prep
%autosetup

%build
cargo build --release --bin pleamar-dfrd --bin pleamar-dfr

%install
install -Dm755 target/release/pleamar-dfrd %{buildroot}%{_bindir}/pleamar-dfrd
install -Dm755 target/release/pleamar-dfr %{buildroot}%{_bindir}/pleamar-dfr

install -Dm644 systemd/99-pleamar-dfr.rules %{buildroot}%{_udevrulesdir}/99-pleamar-dfr.rules
install -Dm644 systemd/pleamar-dfrd.service %{buildroot}%{_unitdir}/pleamar-dfrd.service
install -Dm644 systemd/pleamar-dfr.service %{buildroot}%{_userunitdir}/pleamar-dfr.service

install -Dm644 themes/default/touchbar.plm %{buildroot}%{_datadir}/pleamar-dfr/themes/default/touchbar.plm
install -Dm644 themes/default/touchbar.luau %{buildroot}%{_datadir}/pleamar-dfr/themes/default/touchbar.luau

%post
%systemd_post pleamar-dfrd.service

%preun
%systemd_preun pleamar-dfrd.service

%postun
%systemd_postun_with_restart pleamar-dfrd.service

%files
%license LICENSE NOTICE
%doc README.md docs/hardware-setup.md docs/authoring-plm.md
%{_bindir}/pleamar-dfrd
%{_bindir}/pleamar-dfr
%{_udevrulesdir}/99-pleamar-dfr.rules
%{_unitdir}/pleamar-dfrd.service
%{_userunitdir}/pleamar-dfr.service
%{_datadir}/pleamar-dfr/themes/default/touchbar.plm
%{_datadir}/pleamar-dfr/themes/default/touchbar.luau

%changelog
* Fri Dec 18 2026 pleamar-dfr contributors - 0.1.0-1
- Initial RPM spec for pleamar-dfr and pleamar-dfrd
