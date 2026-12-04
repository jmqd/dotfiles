{
  lib,
  rustPlatform,
}:
rustPlatform.buildRustPackage {
  pname = "switchboard";
  version = "0.1.0";

  # Scoped to what Cargo compiles, including web/* embedded via include_str!,
  # so edits to home-module.nix do not rebuild the binary.
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./clippy.toml
      ./src
      ./tests
      ./web
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  # The tests start the server on a loopback port.
  __darwinAllowLocalNetworking = true;

  meta = {
    description = "Local page that maps live omp sessions to the PRs, issues and threads they touch";
    mainProgram = "switchboard";
    license = lib.licenses.mit;
    platforms = lib.platforms.unix;
  };
}
