Name:           laqtah
Version:        %{laqtah_version}
Release:        1%{?dist}
Summary:        Local-first game clipper
License:        MIT
URL:            https://github.com/its4lion/laqtah
Source0:        laqtah-%{laqtah_version}-linux-%{_arch}.tar.gz
Requires:       ffmpeg
Requires:       alsa-lib
Recommends:     gpu-screen-recorder
BuildArch:      %{_arch}

%description
Laqtah records games in the background, keeps a replay buffer and saves the recent past on
a shortcut. It includes a clip library and a focused editor for trimming and balancing
separate audio tracks.

Capture needs gpu-screen-recorder; probing, playback and export need FFmpeg.

%prep
%setup -q -n laqtah-%{laqtah_version}-linux-%{_arch}

%install
install -Dm755 laqtah %{buildroot}%{_bindir}/laqtah
install -Dm644 laqtah.desktop %{buildroot}%{_datadir}/applications/laqtah.desktop
install -Dm644 laqtah.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/laqtah.png

%files
%{_bindir}/laqtah
%{_datadir}/applications/laqtah.desktop
%{_datadir}/icons/hicolor/256x256/apps/laqtah.png
%doc README.md CHANGELOG.md

%changelog
* Thu Dec 10 2026 Laqtah maintainers <maintainers@laqtah.invalid> - 0.1.0-1
- First release.
