{
  lib,
  rustPlatform,
  pkg-config,
  sqlite,
  runCommandLocal,
  symlinkJoin,
}:
let
  pname = "agent-feedback";
  version = "0.1.0";

  bin = rustPlatform.buildRustPackage {
    inherit pname version;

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

    nativeBuildInputs = [ pkg-config ];
    buildInputs = [ sqlite ];

    meta = {
      description = "Store browser page feedback for coding agents and read it back";
      mainProgram = "agent-feedback";
      license = lib.licenses.mit;
      platforms = lib.platforms.unix;
    };
  };

  # Kept out of the Rust source so extension edits do not rebuild the binaries.
  extension = runCommandLocal "${pname}-extension-${version}" { } ''
    mkdir -p "$out/share/agent-feedback"
    cp -R ${./extension} "$out/share/agent-feedback/extension"
  '';
in
symlinkJoin {
  name = "${pname}-${version}";
  inherit pname version;
  paths = [
    bin
    extension
  ];
  passthru = {
    inherit bin extension;
    # Derived from the manifest's "key"; the host manifest allows only this id.
    extensionId = "dnmbmpladojdfamhgopjbjjccooocmjl";
  };
  inherit (bin) meta;
}
