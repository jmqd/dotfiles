{
  lib,
  callPackage,
  rustPlatform,
  runCommandLocal,
  symlinkJoin,
  git,
  which,
}:
let
  pname = "switchboard";
  version = "0.1.0";

  bin = rustPlatform.buildRustPackage {
    inherit pname version;

    # Scoped to what Cargo compiles, including web/* embedded via include_str!,
    # so edits to extension/, home-module.nix and the Playwright smoke harness
    # (tests/ui) do not rebuild the binary.
    src = lib.fileset.toSource {
      root = ./.;
      fileset = lib.fileset.unions [
        ./Cargo.toml
        ./Cargo.lock
        ./clippy.toml
        ./src
        (lib.fileset.difference ./tests ./tests/ui)
        ./web
      ];
    };
    cargoLock.lockFile = ./Cargo.lock;

    # The tests start the server on a loopback port.
    __darwinAllowLocalNetworking = true;

    # The worktree rollback test drives a real git repository.
    nativeCheckInputs = [
      git
      which
    ];

    meta = {
      description = "Local page that maps live omp sessions to the PRs, issues and threads they touch";
      mainProgram = "switchboard";
      license = lib.licenses.mit;
      platforms = lib.platforms.unix;
    };
  };

  # The omp extension. Its tests run as a flake check and are not installed.
  assetsSrc = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      (lib.fileset.fileFilter (file: !(lib.hasSuffix ".test.ts" file.name)) ./extension)
      ./package.json
    ];
  };

  assets = runCommandLocal "${pname}-assets-${version}" { } ''
    mkdir -p "$out/share/switchboard"
    cp -R ${assetsSrc}/. "$out/share/switchboard/"
  '';

  desktop = callPackage ./desktop { switchboard = bin; };
in
symlinkJoin {
  name = "${pname}-${version}";
  inherit pname version;
  paths = [
    bin
    assets
  ];
  passthru = {
    inherit bin assets desktop;
  };
  inherit (bin) meta;
}
