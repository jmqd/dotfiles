{
  fetchurl,
  lib,
  stdenvNoCC,
  undmg,
}:
let
  # Bump with `flow pin bump rex`.
  pin = lib.importJSON ../../pins/rex.json;
  inherit (pin) version;
  source =
    pin.sources.${stdenvNoCC.hostPlatform.system}
      or (throw "rex is unsupported on ${stdenvNoCC.hostPlatform.system}");
  # The `rex` CLI is the server's own executable, inside the app bundle.
  cliPath = "Contents/Helpers/Rex Server.rex/Contents/MacOS/rex";
in
stdenvNoCC.mkDerivation {
  pname = "rex";
  inherit version;

  src = fetchurl source;

  nativeBuildInputs = [ undmg ];

  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;
  # Generic fixup rewrites bundled scripts and invalidates Apple's signature.
  dontFixup = true;

  installPhase = ''
    runHook preInstall

    mkdir -p "$out/.unpack" "$out/Applications"
    (
      cd "$out/.unpack"
      undmg "$src"
    )
    mv "$out/.unpack/Rex.app" "$out/Applications/"
    rm -rf "$out/.unpack"

    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    app="$out/Applications/Rex.app"
    # Team AG92C3PT77 is Superlogical. A valid signature from anyone else must fail.
    /usr/bin/codesign --verify --deep --strict \
      -R='anchor apple generic and certificate leaf[subject.OU] = "AG92C3PT77"' \
      "$app"
    test -x "$app/Contents/MacOS/Rex"
    test -x "$app/${cliPath}"
    test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")" = ${lib.escapeShellArg version}
    runHook postInstallCheck
  '';

  passthru = { inherit cliPath; };

  meta = {
    description = "Rex terminal multiplexer for Mac";
    homepage = "https://www.superlogical.com/rex";
    license = lib.licenses.unfree;
    platforms = [
      "aarch64-darwin"
    ];
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
