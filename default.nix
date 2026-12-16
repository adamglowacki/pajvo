{ pkgs ? import <nixpkgs> { } }:

let
  fontsConf = pkgs.makeFontsConf {
    fontDirectories = [
      pkgs.liberation_ttf
      pkgs.dejavu_fonts
    ];
  };
in
pkgs.rustPlatform.buildRustPackage {
  pname = "pajvo";
  version = "0.1.0";

  src = pkgs.lib.cleanSourceWith {
    src = ./.;
    filter = path: type:
      let baseName = baseNameOf (toString path);
      in !(baseName == "target" || baseName == "result" || pkgs.lib.hasPrefix "result-" baseName);
  };

  cargoLock = {
    lockFile = ./Cargo.lock;
  };

  nativeBuildInputs = [
    pkgs.pkg-config
    pkgs.wrapGAppsHook3
  ];

  buildInputs = [
    pkgs.gtk3
    pkgs.poppler
    pkgs.cairo
    pkgs.pango
    pkgs.gdk-pixbuf
    pkgs.glib
    pkgs.atk
    pkgs.fontconfig
    pkgs.liberation_ttf
    pkgs.dejavu_fonts
  ];

  preFixup = ''
    gappsWrapperArgs+=(
      --set-default FONTCONFIG_FILE "${fontsConf}"
    )
  '';

  # Ensure tests can find bundled fonts during `cargo test` inside Nix sandbox
  FONTCONFIG_FILE = fontsConf;

  meta = with pkgs.lib; {
    description = "GNOME 3 / GTK 3 graphical application for filling visual PDF forms";
    license = licenses.asl20;
    platforms = platforms.linux;
    mainProgram = "pajvo";
  };
}
