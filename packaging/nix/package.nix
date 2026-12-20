{ lib
, rustPlatform
, pkg-config
, makeWrapper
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
, glib
, gst_all_1
}:

let
  lock = builtins.fromTOML (builtins.readFile ../../Cargo.lock);
  # `nix flake prefetch --json github:anomalyco/rune/<rev>` reports this NAR hash.
  # Every workspace crate from the same Rune checkout shares it.
  runeRev = "b5d6c98ecc4b2b8f66de6dec93613c43d813d366";
  runeSource = "git+https://github.com/anomalyco/rune?rev=${runeRev}#${runeRev}";
  runeHash = "sha256-jfsNepsuqL6aTP6hJHnlU20S7sLcPOUt1VxAWR8jN7k=";
  runeOutputHashes = builtins.listToAttrs (map
    (package: {
      name = "${package.name}-${package.version}";
      value = runeHash;
    })
    (builtins.filter
      (package: (package.source or "") == runeSource)
      lock.package));
in
rustPlatform.buildRustPackage {
  pname = "laqtah";
  version = (lib.importTOML ../../crates/laqtah-cli/Cargo.toml).package.version;

  src = lib.cleanSource ../..;
  cargoDeps = rustPlatform.importCargoLock {
    lockFile = ../../Cargo.lock;
    outputHashes = runeOutputHashes;
  };

  # Rune's rune-text reads its default fonts from `../../../rune/assets`, which
  # resolves to the vendor root in Cargo's normal checkout. The flat vendor
  # directory has `rune-0.0.1` but no `rune`, so link the package back to the
  # name the include path expects after Cargo's vendor directory is configured.
  postConfigure = ''
    ln -sfn rune-0.0.1 ../cargo-vendor-dir/rune
  '';

  nativeBuildInputs = [ pkg-config wayland-protocols makeWrapper ];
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
    glib
    gst_all_1.gstreamer
    gst_all_1.gst-plugins-base
    gst_all_1.gst-plugins-good
    gst_all_1.gst-libav
  ];

  cargoBuildFlags = [ "-p" "laqtah-cli" ];
  doCheck = false;

  postInstall = ''
    install -Dm644 packaging/linux/laqtah.desktop \
      "$out/share/applications/laqtah.desktop"
    install -Dm644 packaging/linux/laqtah.png \
      "$out/share/icons/hicolor/256x256/apps/laqtah.png"
    install -Dm644 CHANGELOG.md "$out/share/doc/laqtah/CHANGELOG.md"

    # Rune loads GStreamer at runtime with dlopen, so the wrapper supplies the libraries and
    # plugin directory that the Nix store keeps outside the default search path.
    wrapProgram "$out/bin/laqtah" \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath [
        glib
        gst_all_1.gstreamer
        gst_all_1.gst-plugins-base
        gst_all_1.gst-plugins-good
        gst_all_1.gst-libav
      ]}" \
      --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : "${lib.makeSearchPath "lib/gstreamer-1.0" [
        gst_all_1.gst-plugins-base
        gst_all_1.gst-plugins-good
        gst_all_1.gst-libav
      ]}"
  '';

  meta = {
    description = "Local-first game clipper with a replay buffer and a focused editor";
    homepage = "https://github.com/its4lion/laqtah";
    license = lib.licenses.mit;
    mainProgram = "laqtah";
    platforms = lib.platforms.linux;
  };
}
