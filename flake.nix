{
  description = "Kosh — Native GPU-accelerated multi-database IDE built with Rust and GPUI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
        linuxRuntimeLibs = pkgs.lib.optionals pkgs.stdenv.isLinux (with pkgs; [
          fontconfig
          freetype
          libxkbcommon
          vulkan-loader
          wayland
          xorg.libX11
          xorg.libXcb
          xorg.libXcursor
          xorg.libXi
        ]);
      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "kosh";
          version = "0.6.2";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" "desktop-application" "--features" "bundled" ];

          nativeBuildInputs = with pkgs; [
            cmake
            pkg-config
            makeWrapper
          ] ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
            clang
          ];

          buildInputs = linuxRuntimeLibs ++ pkgs.lib.optionals pkgs.stdenv.isDarwin (with pkgs.darwin.apple_sdk.frameworks; [
            AppKit
            CoreFoundation
            CoreGraphics
            CoreServices
            CoreText
            Metal
            QuartzCore
            Security
          ]);

          postInstall = pkgs.lib.optionalString pkgs.stdenv.isLinux ''
            wrapProgram $out/bin/kosh \
              --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath linuxRuntimeLibs}"
            install -Dm644 packaging/linux/cd.cc.kosh.Kosh.desktop $out/share/applications/cd.cc.kosh.Kosh.desktop
            install -Dm644 packaging/linux/cd.cc.kosh.Kosh.metainfo.xml $out/share/metainfo/cd.cc.kosh.Kosh.metainfo.xml
            install -Dm644 packaging/assets/kosh.svg $out/share/icons/hicolor/scalable/apps/cd.cc.kosh.Kosh.svg
          '';

          meta = with pkgs.lib; {
            description = "Native GPU-accelerated multi-database IDE built with Rust and GPUI";
            homepage = "https://kosh.cc.cd";
            license = licenses.asl20;
            mainProgram = "kosh";
          };
        };

        apps.default = flake-utils.lib.mkApp {
          drv = self.packages.${system}.default;
        };

        devShells.default = pkgs.mkShell {
          inputsFrom = [ self.packages.${system}.default ];
          packages = with pkgs; [ rustc cargo rustfmt clippy ];
          LD_LIBRARY_PATH = pkgs.lib.optionalString pkgs.stdenv.isLinux (pkgs.lib.makeLibraryPath linuxRuntimeLibs);
        };
      });
}
