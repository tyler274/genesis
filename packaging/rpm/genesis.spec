%bcond_with prebuilt

Name:           genesis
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
Genesis: As I've Written is a pure-Rust personal library, reader, and
audiobook studio featuring SeaORM SQLite storage, Calibre library import
compatibility, multi-format e-book and comic reading, OPDS 1.2/2.0 content
serving, synchronized read-along playback, 150-language translation tools,
single-file full-DB backups, and a local AI-directed audiobook studio.

%package cli
Summary:        Genesis command-line utilities
Requires:       sqlite-libs

%description cli
Command-line tools for managing libraries, converting e-books, generating
audiobooks, and migrating Calibre databases: genesis-db, genesis-convert,
genesis-audiobook, and genesis-migrate.

%package server
Summary:        Genesis OPDS 1.2/2.0 server and web SPA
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
    --package genesis-cli \
    --package genesis-server \
    --package genesis-devices
%endif

%install
install -Dm0755 target/release/genesis-db        %{buildroot}%{_bindir}/genesis-db
install -Dm0755 target/release/genesis-convert   %{buildroot}%{_bindir}/genesis-convert
install -Dm0755 target/release/genesis-audiobook %{buildroot}%{_bindir}/genesis-audiobook
install -Dm0755 target/release/genesis-migrate   %{buildroot}%{_bindir}/genesis-migrate
install -Dm0755 target/release/genesis-server    %{buildroot}%{_bindir}/genesis-server

if [ -d crates/genesis-web/dist ]; then
    install -d %{buildroot}%{_datadir}/genesis/web
    cp -a crates/genesis-web/dist/. %{buildroot}%{_datadir}/genesis/web/
fi

install -Dm0644 packaging/deb/genesis.service \
    %{buildroot}%{_unitdir}/genesis.service
install -Dm0644 packaging/flatpak/moe.dabney.genesis.desktop \
    %{buildroot}%{_datadir}/applications/moe.dabney.genesis.desktop
install -Dm0644 packaging/flatpak/moe.dabney.genesis.metainfo.xml \
    %{buildroot}%{_metainfodir}/moe.dabney.genesis.metainfo.xml

%check
%if %{without prebuilt}
cargo test --release --locked --package genesis-db --package genesis-formats
%endif

%post server
%systemd_post genesis.service

%preun server
%systemd_preun genesis.service

%postun server
%systemd_postun_with_restart genesis.service

%files
%doc README.md

%files cli
%{_bindir}/genesis-db
%{_bindir}/genesis-convert
%{_bindir}/genesis-audiobook
%{_bindir}/genesis-migrate

%files server
%{_bindir}/genesis-server
%{_datadir}/genesis/
%{_unitdir}/genesis.service
%{_datadir}/applications/moe.dabney.genesis.desktop
%{_metainfodir}/moe.dabney.genesis.metainfo.xml

%changelog
* Thu Dec 24 2026 Genesis maintainers <maintainers@dabney.moe> - 0.1.0-1
- Initial RPM spec with cli and server subpackages and hardened systemd unit.
