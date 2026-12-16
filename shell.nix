{ pkgs ? import <nixpkgs> { } }:

let
  fontsConf = pkgs.makeFontsConf {
    fontDirectories = [
      pkgs.liberation_ttf
      pkgs.dejavu_fonts
    ];
  };
in
pkgs.mkShell {
  nativeBuildInputs = [
    pkgs.cargo
    pkgs.rustc
    pkgs.rustfmt
    pkgs.clippy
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

  FONTCONFIG_FILE = fontsConf;
  RUST_BACKTRACE = "1";
}
