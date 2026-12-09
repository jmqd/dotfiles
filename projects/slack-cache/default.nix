{
  lib,
  rustPlatform,
}:
rustPlatform.buildRustPackage {
  pname = "slack-cache";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  meta = {
    description = "Read channels and messages from the Slack desktop app's local IndexedDB cache";
    mainProgram = "slack-cache";
    license = lib.licenses.mit;
    platforms = lib.platforms.unix;
  };
}
