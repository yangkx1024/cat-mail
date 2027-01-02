{
  description = "catmail - a cross-platform email client";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Checks module structure (`korsai check`), with the nightly compiler it is built
    # against. The release CI runs (`structure` in ci.yml): the baseline follows it.
    korsai = {
      url = "github:PfauLabs/korsai/v0.23.0";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, korsai, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          # What catmail-gui links against: nsh's GTK 4 backend and the web views of bodies.
          guiLibs = with pkgs; [
            gtk4
            webkitgtk_6_0
          ];
          # Link with mold: GNU ld turns a one-line change to catmail-gui into a slow
          # rebuild, mostly relinking debug info; mold is several times faster. Only in the
          # shells, so CI and builds outside them keep the default linker. Every shell
          # sets it, or switching between them rebuilds everything.
          linkWithMold = {
            "CARGO_TARGET_${pkgs.stdenv.hostPlatform.rust.cargoEnvVarTarget}_RUSTFLAGS" =
              "-C link-arg=-fuse-ld=mold";
          };
          default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                cargo
                rustc
                clippy
                rustfmt
                rust-analyzer
                cargo-deny
                cargo-nextest
                korsai.packages.${pkgs.stdenv.hostPlatform.system}.default
                mold
                pkg-config
                # packaging/release-notes.py
                python3
                sqlite-interactive
              ]
              ++ guiLibs;

            RUST_SRC_PATH = pkgs.rustPlatform.rustLibSrc;
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath guiLibs;
            env = linkWithMold;
            # Unset means the default directories, which must stay. GTK's GSettings
            # schemas (catmail-gui's file dialogs abort without them) are where
            # wrapGAppsHook would point a packaged app.
            shellHook = ''
              export XDG_DATA_DIRS=${pkgs.gtk4}/share/gsettings-schemas/${pkgs.gtk4.name}:${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:''${XDG_DATA_DIRS:-/usr/local/share:/usr/share}
            '';
          };
          # What testenv/dovecot/run.sh runs.
          servers = with pkgs; [
            dovecot
            mailpit
            openssl
            # Opens the backups catmail encrypts, and encrypts some for it to open.
            age
          ];
        in
        {
          inherit default;

          # The default shell plus the real servers for testenv/dovecot/run.sh.
          testenv = pkgs.mkShell {
            inputsFrom = [ default ];
            packages = servers;
            inherit (default) RUST_SRC_PATH LD_LIBRARY_PATH;
            env = linkWithMold;
          };

          # The default shell plus what website/screenshots/capture.py runs catmail-gui in:
          # a headless compositor, and a session bus and keyring of its own. The unwrapped
          # sway, as the wrapper would start a session bus around it.
          screenshots = pkgs.mkShell {
            inputsFrom = [ default ];
            packages = with pkgs; [
              sway-unwrapped
              grim
              dbus
              gnome-keyring
            ];
            inherit (default) RUST_SRC_PATH LD_LIBRARY_PATH;
            env = linkWithMold;
          };

          # The servers alone, for CI's test job: it builds with its own toolchain, and
          # the default shell's korsai, built from source, would not be ready in time.
          servers = pkgs.mkShell { packages = servers; };

          # The project website (website/): Node for Astro and wrangler. Its own shell, as
          # it shares nothing with the Rust build. The version website.yml sets up.
          website = pkgs.mkShell {
            packages = [ pkgs.nodejs_24 ];
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt-tree);
    };
}
