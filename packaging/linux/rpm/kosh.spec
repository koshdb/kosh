Name:           kosh
Version:        0.6.2
Release:        1%{?dist}
Summary:        Native GPU-accelerated multi-database IDE built with Rust and GPUI

License:        Apache-2.0
URL:            https://kosh.cc.cd
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo rust cmake clang pkgconfig
BuildRequires:  fontconfig-devel freetype-devel libX11-devel libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel vulkan-loader-devel wayland-devel
Requires:       fontconfig freetype libX11 libxcb libxkbcommon libxkbcommon-x11 vulkan-loader wayland

%description
Kosh is a high-performance native multi-database client built with Rust and GPUI,
supporting PostgreSQL, MySQL, MariaDB, SQLite, libSQL, DuckDB, MongoDB, Redis, Valkey,
ClickHouse, and SQL Server, with Pure-Rust Rhai customization and external driver plugins.

%prep
%autosetup

%build
cargo build --release --locked -p desktop-application --features bundled

%install
install -Dm755 target/release/kosh %{buildroot}%{_bindir}/kosh
install -Dm644 packaging/linux/cd.cc.kosh.Kosh.desktop %{buildroot}%{_datadir}/applications/cd.cc.kosh.Kosh.desktop
install -Dm644 packaging/linux/cd.cc.kosh.Kosh.metainfo.xml %{buildroot}%{_datadir}/metainfo/cd.cc.kosh.Kosh.metainfo.xml
install -Dm644 packaging/assets/kosh.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/cd.cc.kosh.Kosh.svg
install -Dm644 packaging/assets/kosh-256.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/cd.cc.kosh.Kosh.png

%files
%{_bindir}/kosh
%{_datadir}/applications/cd.cc.kosh.Kosh.desktop
%{_datadir}/metainfo/cd.cc.kosh.Kosh.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/cd.cc.kosh.Kosh.svg
%{_datadir}/icons/hicolor/256x256/apps/cd.cc.kosh.Kosh.png
