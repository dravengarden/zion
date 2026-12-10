{
  description = "Zion shared memory service";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.vasco = {
    url = "github:dravengarden/vasco/27001c17ef4ac85a675dcefd6d0d504734df92d9";
    inputs.nixpkgs.follows = "nixpkgs";
  };
  outputs = { self, nixpkgs, vasco }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f (import nixpkgs { inherit system; }));
    in {
      packages = forAll (pkgs: pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
        # The product binary: one static executable with no runtime dependencies,
        # so runtime-only hosts receive verified bytes and need no interpreter.
        zion = pkgs.pkgsStatic.rustPlatform.buildRustPackage {
          pname = "zion";
          version = (builtins.fromTOML (builtins.readFile ./crates/zion/Cargo.toml)).package.version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ];
          };
          cargoLock = {
            lockFile = ./Cargo.lock;
            outputHashes = {
              "blitz-discovery-2.0.0" = "sha256-lf6H5Re5AAqVcyAeUtSOVxc8Va57JVpz4VDPC9v9Srg=";
            };
          };
          # jemalloc's configure probes use -Werror while Nix enables
          # _FORTIFY_SOURCE, which needs optimization; keep the C probes optimized.
          CFLAGS = "-O1";
          # Bound resident allocator memory: one arena, no thread
          # cache, freed pages returned at once, no retained mappings. A typo
          # fails the build instead of silently falling back to defaults.
          JEMALLOC_SYS_WITH_MALLOC_CONF =
            "abort_conf:true,background_thread:true,narenas:1,tcache:false,dirty_decay_ms:0,muzzy_decay_ms:0,retain:false,metadata_thp:disabled,thp:never";
          cargoBuildFlags = [ "--bin" "zion" ];
          meta.mainProgram = "zion";
          # The pinned development shell runs the test suite.
          doCheck = false;
        };
      } // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.zion;
      });
      devShells = forAll (pkgs: {
        default = let
          ucd = pkgs.runCommand "zion-ucd-16.0.0" {
            nativeBuildInputs = [ pkgs.unzip ];
            src = pkgs.fetchurl {
              url = "https://www.unicode.org/Public/zipped/16.0.0/UCD.zip";
              hash = "sha256-yG3YHysUpDsMwGSqX4mqckE4aAHjXFnHmE5XmDJjTrI=";
            };
          } ''
            mkdir -p "$out"
            unzip -j "$src" UnicodeData.txt CaseFolding.txt SpecialCasing.txt -d "$out"
          '';
        in pkgs.mkShell {
          ZION_UCD_DIR = ucd;
          # See the zion package: jemalloc's -Werror configure probes.
          CFLAGS = "-O1";
          packages = [ pkgs.just pkgs.rumdl pkgs.git
            pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt
            vasco.packages.${pkgs.stdenv.hostPlatform.system}.default ]
            ++ pkgs.lib.optionals pkgs.stdenv.isLinux
              [ pkgs.gcc pkgs.pkg-config ];
        };
      });
    };
}
