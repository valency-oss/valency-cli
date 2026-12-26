{
  lib,
  rustPlatform,
  pkg-config,
  aws-lc,
  cacert,
  gitMinimal,
}:
let
  cargoToml = lib.importTOML ../Cargo.toml;
in
rustPlatform.buildRustPackage {
  pname = "valency";
  inherit (cargoToml.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../tests
      ../contract
      ../skills
      # Cargo resolves the whole workspace, so the xtask manifest must exist.
      ../xtask
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  cargoBuildFlags = [
    "--package"
    "valency"
  ];
  cargoTestFlags = [
    "--package"
    "valency"
  ];

  # rustls uses aws-lc-rs. The cargo setup hook sets AWS_LC_SYS_USE_SYSTEM=1,
  # so aws-lc-sys links nixpkgs' AWS-LC instead of building its own copy.
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ aws-lc ];

  # The HTTP client loads the system CA store even for 127.0.0.1 test servers,
  # and the sandbox has none.
  # Some tests make a Git repository.
  nativeCheckInputs = [
    cacert
    gitMinimal
  ];

  # Tests bind wiremock servers on 127.0.0.1, which the macOS sandbox blocks by default.
  __darwinAllowLocalNetworking = true;

  meta = {
    inherit (cargoToml.package) description;
    homepage = cargoToml.package.repository;
    license = lib.getLicenseFromSpdxId cargoToml.package.license;
    mainProgram = "valency";
  };
}
