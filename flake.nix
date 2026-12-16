{
  description = "Valency CLI: package and optional development shell";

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
      lib = nixpkgs.lib;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAll =
        f:
        lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );

      toolchainFile = ./rust-toolchain.toml;
      toolchainChannel = (builtins.fromTOML (builtins.readFile toolchainFile)).toolchain.channel;
      distVersion = (builtins.fromTOML (builtins.readFile ./dist-workspace.toml)).dist.cargo-dist-version;
      skillsRefVersion = "0.1.1";

      toolsFor = pkgs: {
        # rustup reads the same file, so both setups build with one toolchain.
        rust = pkgs.rust-bin.fromRustupToolchainFile toolchainFile;
        # Provides `agentskills validate`.
        skills-ref = pkgs.python3Packages.buildPythonApplication {
          pname = "skills-ref";
          version = skillsRefVersion;
          format = "wheel";
          src = pkgs.fetchPypi {
            pname = "skills_ref";
            version = skillsRefVersion;
            format = "wheel";
            dist = "py3";
            python = "py3";
            hash = "sha256-0121u43nGuMB2vXKnLcfilVejG+DptQORqW8Cfj0YbU=";
          };
          dependencies = with pkgs.python3Packages; [
            click
            strictyaml
          ];
        };
      };
    in
    {
      packages = forAll (
        pkgs:
        let
          t = toolsFor pkgs;
          valency = pkgs.callPackage ./nix/package.nix {
            # Build with the dev shell's toolchain, not nixpkgs' rustc.
            rustPlatform = pkgs.makeRustPlatform {
              cargo = t.rust;
              rustc = t.rust;
            };
          };
        in
        {
          inherit valency;
          default = valency;
        }
      );

      apps = forAll (
        pkgs:
        let
          valency = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        in
        {
          default = {
            type = "app";
            program = lib.getExe valency;
            meta.description = valency.meta.description;
          };
        }
      );

      devShells = forAll (
        pkgs:
        let
          t = toolsFor pkgs;
        in
        {
          default = pkgs.mkShell {
            name = "valency-cli";
            # No inputsFrom: the package's aws-lc and pkg-config would make
            # aws-lc-sys link nixpkgs' AWS-LC here, while release builds compile
            # it from source. Tests in this shell should match the release.
            packages = [
              t.rust
              t.skills-ref
              (pkgs.python3.withPackages (ps: [ ps.jsonschema ]))
              pkgs.cargo-deny
              pkgs.cargo-dist
              # Available, not enabled. Set RUSTC_WRAPPER=sccache yourself to use it.
              pkgs.sccache
              pkgs.git
            ];
          };
        }
      );

      checks = forAll (
        pkgs:
        let
          t = toolsFor pkgs;
          # Fail evaluation when nixpkgs or rust-overlay moves a tool off the repo pin.
          assertions = [
            {
              ok = lib.hasPrefix "${toolchainChannel}." t.rust.version || t.rust.version == toolchainChannel;
              msg = "rust ${t.rust.version} does not match rust-toolchain.toml channel ${toolchainChannel}";
            }
            {
              ok = pkgs.cargo-dist.version == distVersion;
              msg = "cargo-dist ${pkgs.cargo-dist.version} does not match dist-workspace.toml ${distVersion}";
            }
          ];
          failed = builtins.filter (a: !a.ok) assertions;
        in
        {
          pins =
            if failed == [ ] then
              pkgs.runCommand "valency-cli-pins" { } "touch $out"
            else
              throw ("pin drift: " + lib.concatMapStringsSep "; " (a: a.msg) failed);
          devShell = self.devShells.${pkgs.stdenv.hostPlatform.system}.default;
          # Builds the package and runs the test suite in the sandbox.
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        }
      );

      formatter = forAll (pkgs: pkgs.nixfmt-tree);
    };
}
