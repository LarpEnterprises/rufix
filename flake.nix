{
  description = "Rufix: make bootable USB drives on Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
      inherit (pkgs) lib;
      # The version has one source of truth: Cargo.toml.
      inherit ((lib.importTOML ./Cargo.toml).workspace.package) version;

      # Opened at run time by the desktop app, so the linker can't record them.
      runtimeLibs = with pkgs; [ vulkan-loader wayland libxkbcommon libGL ];
      # pkexec is deliberately absent: it has to be the system's setuid one.
      runtimeTools = with pkgs; [
        util-linux parted dosfstools ntfs3g exfatprogs e2fsprogs
        p7zip cdrkit wimlib curl systemd
      ];

      rufix = pkgs.rustPlatform.buildRustPackage {
        pname = "rufix";
        inherit version;
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "rufix" "-p" "rufix-gui" ];
        # Tests need disk tools and run in the main CI workflow.
        doCheck = false;

        nativeBuildInputs = with pkgs; [ pkg-config cmake makeWrapper ];
        buildInputs = with pkgs; [
          fontconfig freetype openssl zstd alsa-lib glib
          libxkbcommon wayland xorg.libxcb
        ];

        postInstall = ''
          install -Dm644 packaging/appimage/rufix.desktop -t $out/share/applications
          for size in 32 48 64 128 256 512; do
            install -Dm644 packaging/appimage/icons/rufix-$size.png \
              $out/share/icons/hicolor/''${size}x''${size}/apps/rufix.png
          done
          for bin in rufix rufix-gui; do
            wrapProgram $out/bin/$bin \
              --suffix PATH : ${lib.makeBinPath runtimeTools} \
              --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
          done
        '';

        meta = {
          description = "Make bootable USB drives on Linux";
          homepage = "https://github.com/LarpEnterprises/rufix";
          license = lib.licenses.mit;
          platforms = [ "x86_64-linux" ];
          mainProgram = "rufix-gui";
        };
      };
    in
    {
      packages.x86_64-linux = { inherit rufix; default = rufix; };
    };
}
