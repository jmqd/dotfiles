{
  lib,
  stdenv,
  runtimeShell,
  writeText,
  rcodesign,
  versionCheckHook,
  switchboard ? null,
}:
let
  pname = "switchboard-desktop";
  version = "0.3.0";
  app = "Applications/Switchboard.app";
  infoPlist = writeText "Info.plist" (
    lib.generators.toPlist { escape = true; } {
      CFBundleIdentifier = "com.github.jmqd.switchboard";
      CFBundleName = "Switchboard";
      CFBundleDisplayName = "Switchboard";
      CFBundleExecutable = "switchboard-desktop";
      CFBundlePackageType = "APPL";
      CFBundleInfoDictionaryVersion = "6.0";
      CFBundleShortVersionString = version;
      CFBundleVersion = version;
      NSHighResolutionCapable = true;
      # A bundle gets App Transport Security, which refuses the daemon's plain
      # http on loopback. The poll goes to 127.0.0.1, which ATS exempts.
      NSAppTransportSecurity.NSExceptionDomains."switchboard.localhost".NSExceptionAllowsInsecureHTTPLoads =
        true;
    }
  );
in
stdenv.mkDerivation {
  inherit pname version;

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./macos.m
      ./alerts.h
      ./alerts.m
      ./alerts_test.m
    ];
  };

  # Signs the bundle as a whole, binding Info.plist to the executable: the
  # linker's own ad hoc signature covers only the executable, under its file
  # name, and UserNotifications knows an app by its bundle.
  nativeBuildInputs = lib.optional stdenv.hostPlatform.isDarwin rcodesign;

  buildPhase = ''
    runHook preBuild
    ${
      if stdenv.hostPlatform.isDarwin then
        ''
          $CC -O2 -Wall -Wextra -Werror -fobjc-arc \
            -DSWITCHBOARD_VERSION='"${version}"' \
            -framework Cocoa -framework WebKit -framework UserNotifications \
            macos.m alerts.m -o switchboard-desktop
        ''
      else
        ''
          cat > switchboard-desktop <<'EOF'
          #!/bin/sh
          set -eu
          for arg in "$@"; do
            case "$arg" in
              --version|-V) printf 'switchboard-desktop ${version}\n'; exit 0 ;;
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

  doCheck = stdenv.hostPlatform.isDarwin && stdenv.buildPlatform.canExecute stdenv.hostPlatform;
  checkPhase = ''
    runHook preCheck
    $CC -O2 -Wall -Wextra -Werror -fobjc-arc -framework Foundation \
      alerts.m alerts_test.m -o alerts-test
    ./alerts-test
    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall
    ${
      if stdenv.hostPlatform.isDarwin then
        ''
          install -Dm755 switchboard-desktop "$out/${app}/Contents/MacOS/switchboard-desktop"
          install -Dm644 ${infoPlist} "$out/${app}/Contents/Info.plist"
          # Run from inside the bundle, so the process is the app (its bundle
          # id, defaults and notification permission), not a bare executable.
          mkdir -p "$out/bin"
          cat > "$out/bin/switchboard-desktop" <<EOF
          #!${runtimeShell}
          exec "$out/${app}/Contents/MacOS/switchboard-desktop" "\$@"
          EOF
          chmod 755 "$out/bin/switchboard-desktop"
        ''
      else
        ''
          install -Dm755 switchboard-desktop "$out/bin/switchboard-desktop"
        ''
    }
    runHook postInstall
  '';

  # Last, so that no fixup step changes the bundle after it is sealed.
  postFixup = lib.optionalString stdenv.hostPlatform.isDarwin ''
    rcodesign sign "$out/${app}"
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
