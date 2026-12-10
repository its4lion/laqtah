{ lib
, rustPlatform
, pkg-config
, alsa-lib
, dbus
, fontconfig
, freetype
, udev
, wayland
, wayland-protocols
, libxkbcommon
, libx11
, libxcb
, libXcursor
, libXrandr
, libXi
, libGL
, openssl
}:

rustPlatform.buildRustPackage {
  pname = "laqtah";
  version = (lib.importTOML ../../crates/laqtah-cli/Cargo.toml).package.version;

  src = lib.cleanSource ../..;
  cargoLock.lockFile = ../../Cargo.lock;

  nativeBuildInputs = [ pkg-config wayland-protocols ];
  buildInputs = [
    alsa-lib
    dbus
    fontconfig
    freetype
    udev
    wayland
    libxkbcommon
    libx11
    libxcb
    libXcursor
    libXrandr
    libXi
    libGL
    openssl
  ];

  cargoBuildFlags = [ "-p" "laqtah-cli" ];
  doCheck = false;

  postInstall = ''
    install -Dm644 packaging/linux/laqtah.desktop \
      "$out/share/applications/laqtah.desktop"
    install -Dm644 packaging/linux/laqtah.png \
      "$out/share/icons/hicolor/256x256/apps/laqtah.png"
    install -Dm644 CHANGELOG.md "$out/share/doc/laqtah/CHANGELOG.md"
  '';

  meta = {
    description = "Local-first game clipper with a replay buffer and a focused editor";
    homepage = "https://github.com/its4lion/laqtah";
    license = lib.licenses.mit;
    mainProgram = "laqtah";
    platforms = lib.platforms.linux;
  };
}
