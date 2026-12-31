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

  # Scoped to what Cargo compiles, including web/* embedded via include_str!,
  # so edits to extension/, home-module.nix and tests/ do not rebuild the
  # binary.
  crateFiles = lib.fileset.unions [
    ./Cargo.toml
    ./Cargo.lock
    ./clippy.toml
    ./src
    ./web
  ];

  bin = rustPlatform.buildRustPackage {
    inherit pname version;

    src = lib.fileset.toSource {
      root = ./.;
      fileset = crateFiles;
    };
    cargoLock.lockFile = ./Cargo.lock;

    # The tests take about as long as the build, so they are a flake check
    # (crateTests) and installing does not wait for them.
    doCheck = false;

    meta = {
      description = "Local page that maps live omp sessions to the PRs, issues and threads they touch";
      mainProgram = "switchboard";
      license = lib.licenses.mit;
      platforms = lib.platforms.unix;
    };
  };

  # Runs the crate's tests and installs nothing.
  crateTests = rustPlatform.buildRustPackage {
    pname = "${pname}-crate-tests";
    inherit version;

    # Without the Playwright smoke harness, which Cargo does not run.
    src = lib.fileset.toSource {
      root = ./.;
      fileset = lib.fileset.union crateFiles (lib.fileset.difference ./tests ./tests/ui);
    };
    cargoLock.lockFile = ./Cargo.lock;

    # The tests start the server on a loopback port.
    __darwinAllowLocalNetworking = true;

    # The worktree rollback test drives a real git repository.
    nativeCheckInputs = [
      git
      which
    ];

    # `cargo test` compiles what it needs.
    dontCargoBuild = true;
    installPhase = ''
      runHook preInstall
      touch "$out"
      runHook postInstall
    '';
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
    tests.crate = crateTests;
  };
  inherit (bin) meta;
}
