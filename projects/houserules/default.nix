{
  lib,
  rustPlatform,
  git,
}:
rustPlatform.buildRustPackage {
  pname = "houserules";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
      ./tests
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  # tests/cli.rs builds throwaway repositories to exercise --base.
  nativeCheckInputs = [ git ];

  meta = {
    description = "Check and fix code against personal house rules";
    mainProgram = "houserules";
    license = lib.licenses.mit;
    platforms = lib.platforms.unix;
  };
}
