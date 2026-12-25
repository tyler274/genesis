%bcond_with prebuilt

Name:           calibre-rs
Version:        0.1.0
Release:        1%{?dist}
Summary:        Genesis: As I've Written — pure-Rust e-book library, OPDS server, reader, audiobook studio, and full-DB backups

License:        GPL-3.0-or-later
URL:            https://github.com/tyler274/genesis
Source0:        %{url}/archive/refs/tags/v%{version}/%{name}-%{version}.tar.gz

%if %{without prebuilt}
BuildRequires:  cargo
BuildRequires:  rust >= 1.88
BuildRequires:  pkgconfig
BuildRequires:  openssl-devel
BuildRequires:  sqlite-devel
%endif
BuildRequires:  systemd-rpm-macros

Requires:       %{name}-cli = %{version}-%{release}
Requires:       %{name}-server = %{version}-%{release}

%description
Genesis: As I've Written (calibre-rs) is a pure-Rust reimplementation of the
Calibre e-book library ecosystem featuring SeaORM SQLite storage, multi-format
conversion, OPDS 1.2/2.0 content serving, synchronized read-along playback,
150-language translation tools, single-file full-DB backups, and an AI-directed
audiobook studio.

%package cli
Summary:        calibre-rs command-line utilities
Requires:       sqlite-libs

%description cli
Command-line tools for managing Calibre libraries, converting e-books,
generating audiobooks, and migrating databases: calibredb-rs,
ebook-convert-rs, audiobook-rs, and calibre-migrate-rs.

%package server
Summary:        calibre-rs OPDS 1.2/2.0 server and web SPA
Requires:       sqlite-libs
%{?systemd_requires}

%description server
Authenticated OPDS 1.2/2.0 content server, SeaORM sync API, audiobook
studio SSE endpoint, byte-range media streaming, and bundled WASM web UI.

%prep
%autosetup -n %{name}-%{version}

%build
%if %{without prebuilt}
cargo build --release --locked \
    --package calibre-cli \
    --package calibre-server \
    --package calibre-devices
%endif

%install
install -Dm0755 target/release/calibredb-rs       %{buildroot}%{_bindir}/calibredb-rs
install -Dm0755 target/release/ebook-convert-rs   %{buildroot}%{_bindir}/ebook-convert-rs
install -Dm0755 target/release/audiobook-rs       %{buildroot}%{_bindir}/audiobook-rs
install -Dm0755 target/release/calibre-migrate-rs %{buildroot}%{_bindir}/calibre-migrate-rs
install -Dm0755 target/release/calibre-server-rs  %{buildroot}%{_bindir}/calibre-server-rs

if [ -d crates/calibre-web/dist ]; then
    install -d %{buildroot}%{_datadir}/calibre-rs/web
    cp -a crates/calibre-web/dist/. %{buildroot}%{_datadir}/calibre-rs/web/
fi

install -Dm0644 packaging/deb/calibre-rs.service \
    %{buildroot}%{_unitdir}/calibre-rs.service
install -Dm0644 packaging/flatpak/moe.dabney.calibrers.desktop \
    %{buildroot}%{_datadir}/applications/moe.dabney.calibrers.desktop
install -Dm0644 packaging/flatpak/moe.dabney.calibrers.metainfo.xml \
    %{buildroot}%{_metainfodir}/moe.dabney.calibrers.metainfo.xml

%check
%if %{without prebuilt}
cargo test --release --locked --package calibre-db --package calibre-formats
%endif

%post server
%systemd_post calibre-rs.service

%preun server
%systemd_preun calibre-rs.service

%postun server
%systemd_postun_with_restart calibre-rs.service

%files
%doc README.md

%files cli
%{_bindir}/calibredb-rs
%{_bindir}/ebook-convert-rs
%{_bindir}/audiobook-rs
%{_bindir}/calibre-migrate-rs

%files server
%{_bindir}/calibre-server-rs
%{_datadir}/calibre-rs/
%{_unitdir}/calibre-rs.service
%{_datadir}/applications/moe.dabney.calibrers.desktop
%{_metainfodir}/moe.dabney.calibrers.metainfo.xml

%changelog
* Thu Dec 24 2026 calibre-rs maintainers <maintainers@dabney.moe> - 0.1.0-1
- Initial RPM spec with cli and server subpackages and hardened systemd unit.
