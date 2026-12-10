{
  lib,
  rustPlatform,
  git,
}:
rustPlatform.buildRustPackage {
  pname = "blankline-fmt";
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
    description = "Insert a blank line after multi-line block statements in Rust code";
    mainProgram = "blankline-fmt";
    license = lib.licenses.mit;
    platforms = lib.platforms.unix;
  };
}
