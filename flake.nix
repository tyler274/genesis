{
  description = "Genesis: As I've Written — pure-Rust e-book library, OPDS server, reader, audiobook studio, and full-DB backups";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    let
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      toolchainToml = builtins.fromTOML (builtins.readFile ./rust-toolchain.toml);
      version = cargoToml.workspace.package.version;
      rustChannel = toolchainToml.toolchain.channel;

      mkPackages = system:
        let
          overlays = [ (import rust-overlay) ];
          pkgs = import nixpkgs { inherit system overlays; };
          rustToolchainSet =
            if rustChannel == "stable" then
              pkgs.rust-bin.stable.latest
            else
              pkgs.rust-bin.stable.${rustChannel};
          rustToolchain = rustToolchainSet.default.override {
            extensions = [ "rust-src" "rustfmt" "clippy" ];
          };
          rustPlatform = pkgs.makeRustPlatform {
            cargo = rustToolchain;
            rustc = rustToolchain;
          };
          webDist = ./crates/genesis-web/dist;

          commonBuildInputs = with pkgs; [
            openssl
            sqlite
          ];
          commonNativeBuildInputs = with pkgs; [
            pkg-config
          ];

          genesis-cli = rustPlatform.buildRustPackage {
            pname = "genesis-cli";
            inherit version;
            src = self;
            cargoLock.lockFile = ./Cargo.lock;
            cargoBuildFlags = [
              "--package" "genesis-cli"
              "--package" "genesis-devices"
            ];
            nativeBuildInputs = commonNativeBuildInputs;
            buildInputs = commonBuildInputs;
            doCheck = false;
            meta = with pkgs.lib; {
              description = "Pure-Rust Genesis CLI tools (genesis-db, genesis-convert, genesis-audiobook, genesis-migrate)";
              homepage = "https://github.com/tyler274/genesis";
              license = licenses.gpl3Plus;
              mainProgram = "genesis-db";
              platforms = platforms.linux;
            };
          };

          genesis-server = rustPlatform.buildRustPackage {
            pname = "genesis-server";
            inherit version;
            src = self;
            cargoLock.lockFile = ./Cargo.lock;
            cargoBuildFlags = [ "--package" "genesis-server" ];
            nativeBuildInputs = commonNativeBuildInputs;
            buildInputs = commonBuildInputs;
            doCheck = false;
            postInstall = ''
              if [ -d ${webDist} ]; then
                mkdir -p "$out/share/genesis/web"
                cp -r ${webDist}/. "$out/share/genesis/web/"
              fi
            '';
            meta = with pkgs.lib; {
              description = "Authenticated OPDS 1.2/2.0 content server, SeaORM sync, and audiobook studio API";
              homepage = "https://github.com/tyler274/genesis";
              license = licenses.gpl3Plus;
              mainProgram = "genesis-server";
              platforms = platforms.linux;
            };
          };

          genesis = pkgs.symlinkJoin {
            name = "genesis-${version}";
            paths = [
              genesis-cli
              genesis-server
            ];
            postBuild = ''
              install -Dm644 ${./packaging/flatpak/moe.dabney.genesis.desktop} \
                "$out/share/applications/moe.dabney.genesis.desktop"
              install -Dm644 ${./packaging/flatpak/moe.dabney.genesis.metainfo.xml} \
                "$out/share/metainfo/moe.dabney.genesis.metainfo.xml"
              if [ -f ${./apps/genesis-tauri/src-tauri/icons/128x128.png} ]; then
                install -Dm644 ${./apps/genesis-tauri/src-tauri/icons/128x128.png} \
                  "$out/share/icons/hicolor/128x128/apps/moe.dabney.genesis.png"
              fi
            '';
            meta = with pkgs.lib; {
              description = "Complete Genesis: As I've Written suite (CLI tools, OPDS/Web server, and migration utilities)";
              homepage = "https://github.com/tyler274/genesis";
              license = licenses.gpl3Plus;
              mainProgram = "genesis-server";
              platforms = platforms.linux;
            };
          };
        in
        {
          inherit genesis-cli genesis-server genesis;
          default = genesis;
        };

      mkDevShells = system:
        let
          overlays = [ (import rust-overlay) ];
          pkgs = import nixpkgs { inherit system overlays; };
          rustToolchainSet =
            if rustChannel == "stable" then
              pkgs.rust-bin.stable.latest
            else
              pkgs.rust-bin.stable.${rustChannel};
          rustToolchain = rustToolchainSet.default.override {
            extensions = [ "rust-src" "rustfmt" "clippy" "rust-analyzer" ];
          };
          wasmToolchain = rustToolchainSet.default.override {
            targets = [ "wasm32-unknown-unknown" "wasm32-wasip1" ];
            extensions = [ "rust-src" ];
          };
          webkitgtk = pkgs.webkitgtk_4_1 or pkgs.webkit2gtk_4_1;
          # Desktop runtime libraries required by `genesis-desktop` (GTK3, WebKit2GTK 4.1,
          # soup3, librsvg, libayatana-appindicator3 for optional system tray, OpenSSL).
          # Note: `apps/genesis-tauri/src-tauri/build.rs` embeds `-Wl,-rpath,<libdir>` for
          # `libayatana-appindicator` when built inside a Nix shell so launches do not
          # require LD_LIBRARY_PATH; `libappindicator-sys` is also guarded by a runtime
          # `dlopen` probe + `catch_unwind` fallback in `src/lib.rs`.
          tauriRuntimeLibs = with pkgs; [
            gtk3
            webkitgtk
            libsoup_3
            librsvg
            libayatana-appindicator
            openssl
          ];
        in
        {
          default = pkgs.mkShell {
            name = "genesis-dev";
            packages = with pkgs; [
              rustToolchain
              pkg-config
              openssl
              sqlite
              ffmpeg
              wasm-bindgen-cli
              binaryen
              just
              jq
              perl
              binutils
              gnutar
              gzip
            ];
            env = {
              RUST_TOOLCHAIN_CHANNEL = rustChannel;
              OPENSSL_NO_VENDOR = "1";
            };
          };

          tauri-desktop = pkgs.mkShell {
            name = "genesis-tauri-desktop";
            packages = with pkgs; [
              rustToolchain
              pkg-config
              gtk3
              webkitgtk
              libsoup_3
              librsvg
              libayatana-appindicator
              glib
              cairo
              pango
              gdk-pixbuf
              atk
              openssl
              sqlite
              cargo-tauri
              wasm-bindgen-cli
              binaryen
            ];
            env = {
              RUST_TOOLCHAIN_CHANNEL = rustChannel;
              OPENSSL_NO_VENDOR = "1";
            };
            shellHook = ''
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath tauriRuntimeLibs}:''${LD_LIBRARY_PATH:-}"
            '';
          };

          cuda-rtx4090 = pkgs.mkShell {
            name = "genesis-cuda-rtx4090";
            packages = with pkgs; [
              rustToolchain
              pkg-config
              cmake
              ninja
              gcc
              openssl
              sqlite
              ffmpeg
              cudaPackages.cudatoolkit
              cudaPackages.cuda_nvcc
              cudaPackages.cudnn
            ];
            env = {
              RUST_TOOLCHAIN_CHANNEL = rustChannel;
              CMAKE_CUDA_ARCHITECTURES = "89";
              CUDA_PATH = "${pkgs.cudaPackages.cudatoolkit}";
              CUDNN_PATH = "${pkgs.cudaPackages.cudnn}";
            };
            shellHook = ''
              export LD_LIBRARY_PATH="/run/opengl-driver/lib:${pkgs.lib.makeLibraryPath [
                pkgs.cudaPackages.cudatoolkit
                pkgs.cudaPackages.cudnn
                pkgs.openssl
              ]}:''${LD_LIBRARY_PATH:-}"
            '';
          };

          wasm = pkgs.mkShell {
            name = "genesis-wasm";
            packages = with pkgs; [
              wasmToolchain
              wasm-bindgen-cli
              binaryen
              just
              jq
            ];
            env = {
              RUST_TOOLCHAIN_CHANNEL = rustChannel;
            };
          };

          voice-lab = pkgs.mkShell {
            name = "genesis-voice-lab";
            packages = with pkgs; [
              python312
              uv
              ffmpeg
              sox
              libsndfile
              soxr
              yt-dlp
              jq
              curl
              mypy
              ruff
              portaudio
              glib
              libGL
              alsa-lib
            ];
            env = {
              HF_HUB_DISABLE_TELEMETRY = "1";
              HF_HUB_DISABLE_XET = "1";
              DO_NOT_TRACK = "1";
              UV_PYTHON = "${pkgs.python312}/bin/python3.12";
              UV_PYTHON_DOWNLOADS = "never";
              UV_HTTP_TIMEOUT = "240";
              OMP_NUM_THREADS = "4";
              TRITON_LIBCUDA_PATH = "/run/opengl-driver/lib";
            };
            shellHook = ''
              export LD_LIBRARY_PATH="/run/opengl-driver/lib:${pkgs.lib.makeLibraryPath (with pkgs; [
                stdenv.cc.cc.lib
                zlib
                libsndfile
                soxr
                portaudio
                sox
                glib
                libGL
                alsa-lib
              ])}:''${LD_LIBRARY_PATH:-}"
              VOICE_LAB_ROOT="''${VOICE_LAB_DIR:-}"
              if [ -n "$VOICE_LAB_ROOT" ] && [ -d "$VOICE_LAB_ROOT/.omni" ]; then
                for d in "$VOICE_LAB_ROOT"/.omni/lib/python*/site-packages/nvidia/*/lib; do
                  [ -d "$d" ] && export LD_LIBRARY_PATH="$d:$LD_LIBRARY_PATH"
                done
              fi
            '';
          };
        };

      nixosModule = { config, lib, pkgs, ... }:
        let
          cfg = config.services.genesis;
          defaultPkg =
            if self.packages ? ${pkgs.stdenv.hostPlatform.system} then
              self.packages.${pkgs.stdenv.hostPlatform.system}.genesis-server
            else
              pkgs.hello;
          effectiveWebDir =
            if cfg.webDir != null then cfg.webDir else "${cfg.package}/share/genesis/web";
          execArgs = [
            "${cfg.package}/bin/genesis-server"
            "--host" cfg.host
            "--port" (toString cfg.port)
            "--library" (toString cfg.library)
            "--state-dir" (toString cfg.stateDir)
            "--title" cfg.catalogTitle
            "--web-dir" (toString effectiveWebDir)
          ]
          ++ lib.optional cfg.authRequired "--auth-required"
          ++ lib.optional (!cfg.authRequired) "--no-auth"
          ++ lib.optional cfg.cookieSecure "--cookie-secure"
          ++ cfg.extraArgs;
        in
        {
          options.services.genesis = {
            enable = lib.mkEnableOption "Genesis OPDS, sync, and audiobook studio server";

            package = lib.mkOption {
              type = lib.types.package;
              default = defaultPkg;
              defaultText = lib.literalExpression "pkgs.genesis-server";
              description = "The genesis-server package providing `genesis-server`.";
            };

            host = lib.mkOption {
              type = lib.types.str;
              default = "127.0.0.1";
              description = "Interface IP address to bind.";
            };

            port = lib.mkOption {
              type = lib.types.port;
              default = 8080;
              description = "TCP port for `genesis-server` to listen on.";
            };

            library = lib.mkOption {
              type = lib.types.path;
              default = "/var/lib/genesis/library";
              description = "Path to the library directory containing `metadata.db`.";
            };

            stateDir = lib.mkOption {
              type = lib.types.path;
              default = "/var/lib/genesis/state";
              description = "Persistent state directory holding `auth.db` and studio job metadata.";
            };

            catalogTitle = lib.mkOption {
              type = lib.types.str;
              default = "Genesis: As I've Written";
              description = "Human-readable catalog title advertised in OPDS feeds.";
            };

            designBundleDir = lib.mkOption {
              type = lib.types.nullOr lib.types.path;
              default = null;
              description = "Optional OmniVoice Design voice bundle directory exported as `GENESIS_DESIGN_DIR` (and legacy `CALIBRE_RS_DESIGN_DIR`).";
            };

            authRequired = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Require authentication for `/api/*` and `/opds/*` endpoints.";
            };

            cookieSecure = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = "Set the `Secure` attribute on session cookies (enable behind HTTPS).";
            };

            webDir = lib.mkOption {
              type = lib.types.nullOr lib.types.path;
              default = null;
              description = "Override directory containing built `genesis-web` SPA assets.";
            };

            openFirewall = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = "Open `services.genesis.port` in the NixOS firewall.";
            };

            extraArgs = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Additional CLI arguments appended to `genesis-server`.";
            };
          };

          config = lib.mkIf cfg.enable {
            networking.firewall.allowedTCPPorts = lib.mkIf cfg.openFirewall [ cfg.port ];

            systemd.services.genesis = {
              description = "Genesis OPDS, Sync, and Audiobook Studio Server";
              after = [ "network-online.target" ];
              wants = [ "network-online.target" ];
              wantedBy = [ "multi-user.target" ];

              environment = lib.optionalAttrs (cfg.designBundleDir != null) {
                GENESIS_DESIGN_DIR = toString cfg.designBundleDir;
                CALIBRE_RS_DESIGN_DIR = toString cfg.designBundleDir;
              };

              serviceConfig = {
                Type = "simple";
                ExecStart = lib.escapeShellArgs execArgs;
                Restart = "on-failure";
                RestartSec = "5s";

                # Dynamic unprivileged execution
                DynamicUser = true;
                StateDirectory = "genesis genesis/state genesis/library";
                StateDirectoryMode = "0750";

                # Filesystem & privilege hardening
                ProtectSystem = "strict";
                ProtectHome = true;
                ReadWritePaths = [
                  (toString cfg.stateDir)
                  (toString cfg.library)
                ];
                ReadOnlyPaths =
                  [ (toString effectiveWebDir) ]
                  ++ lib.optional (cfg.designBundleDir != null) (toString cfg.designBundleDir);
                PrivateTmp = true;
                PrivateDevices = true;
                NoNewPrivileges = true;
                CapabilityBoundingSet = "";
                AmbientCapabilities = "";
                LockPersonality = true;
                RestrictSUIDSGID = true;
                RestrictRealtime = true;
                RestrictNamespaces = true;
                RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" ];
                ProtectKernelTunables = true;
                ProtectKernelModules = true;
                ProtectKernelLogs = true;
                ProtectControlGroups = true;
                ProtectClock = true;
                ProtectHostname = true;
                SystemCallArchitectures = "native";
                SystemCallFilter = [ "@system-service" "~@privileged" ];
                UMask = "0027";
              };
            };
          };
        };
    in
    {
      packages.x86_64-linux = mkPackages "x86_64-linux";
      devShells.x86_64-linux = mkDevShells "x86_64-linux";
      nixosModules.genesis = nixosModule;
      nixosModules.default = nixosModule;
    };
}
