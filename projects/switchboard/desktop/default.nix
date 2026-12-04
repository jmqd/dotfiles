{
  lib,
  stdenv,
  versionCheckHook,
  switchboard ? null,
}:
let
  pname = "switchboard-desktop";
  version = "0.2.0";
in
stdenv.mkDerivation {
  inherit pname version;

  src = lib.fileset.toSource {
    root = ./.;
    fileset = ./macos.m;
  };

  buildPhase = ''
    runHook preBuild
    ${
      if stdenv.hostPlatform.isDarwin then
        ''
          $CC -O2 -Wall -Wextra -Werror -fobjc-arc \
            -framework Cocoa -framework WebKit \
            macos.m -o switchboard-desktop
        ''
      else
        ''
          cat > switchboard-desktop <<'EOF'
          #!/bin/sh
          set -eu
          for arg in "$@"; do
            case "$arg" in
              --version|-V) printf 'switchboard-desktop 0.2.0\n'; exit 0 ;;
              --help|-h) printf 'Usage: switchboard-desktop [--state-dir <dir>] [--port <port>]\n'; exit 0 ;;
            esac
          done
          exec ${if switchboard != null then "${switchboard}/bin/switchboard" else "switchboard"} open "$@"
          EOF
          chmod +x switchboard-desktop
        ''
    }
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -Dm755 switchboard-desktop "$out/bin/switchboard-desktop"
    runHook postInstall
  '';

  doInstallCheck = stdenv.buildPlatform.canExecute stdenv.hostPlatform;
  nativeInstallCheckInputs = [ versionCheckHook ];
  versionCheckProgramArg = "--version";

  meta = {
    description = "Dedicated desktop window wrapper for the local Switchboard daemon";
    mainProgram = "switchboard-desktop";
    license = lib.licenses.mit;
    platforms = lib.platforms.unix;
  };
}
