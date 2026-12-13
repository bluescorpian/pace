{
  description = "pace: a machine-wide scheduler for heavy developer commands";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAll =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
      # The toolchain, its components and its cross targets come from
      # rust-toolchain.toml, which CI's rustup reads too.
      toolchain = pkgs: pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
    in
    {
      packages = forAll (pkgs: rec {
        pace =
          let
            rustPlatform = pkgs.makeRustPlatform {
              cargo = toolchain pkgs;
              rustc = toolchain pkgs;
            };
          in
          rustPlatform.buildRustPackage {
            pname = "pace";
            inherit (cargoToml.package) version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./src
                # `pace setup` compiles these in (src/setup.rs include_str!).
                ./claude-code/hooks/line.ts
                ./amp/index.ts
                # `cargo test` builds the examples as well as the tests.
                ./examples
                ./tests
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;
            # tests/cli.rs runs these; the build sandbox has neither.
            nativeCheckInputs = [
              pkgs.git
              pkgs.ps
            ];
            meta = {
              inherit (cargoToml.package) description;
              license = pkgs.lib.licenses.mit;
              mainProgram = "pace";
            };
          };
        default = pace;
      });

      apps = forAll (pkgs: {
        default = {
          type = "app";
          program = pkgs.lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.pace;
          meta.description = cargoToml.package.description;
        };
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [
            (toolchain pkgs)
            pkgs.actionlint
            pkgs.shellcheck
            # Runs the mod's line.ts tests; 22.18+ strips TypeScript types.
            pkgs.nodejs_22
          ];
        };
        # The public benchmark (bench/README.md): builds pace and the replay,
        # and holds every toolchain the batch's repositories use, so a run
        # on another machine uses the same versions.
        bench = pkgs.mkShell {
          packages = [
            (toolchain pkgs)
            # Node 24, the LTS both Vue and React pin (.node-version,
            # .nvmrc): two of React's stream tests fail on Node 22.
            pkgs.nodejs_24
            pkgs.pnpm
            # React's lockfile is Yarn 1's; run it on the same Node.
            (pkgs.yarn.override { nodejs = pkgs.nodejs_24; })
            pkgs.go
            pkgs.git
            # typst-cli links OpenSSL.
            pkgs.pkg-config
            pkgs.openssl
          ];
        };
      });
    };
}
