{
  fetchurl,
  lib,
  stdenvNoCC,
  undmg,
}:
let
  # Bump with `flow pin bump wispr-flow`.
  pin = lib.importJSON ../../pins/wispr-flow.json;
  inherit (pin) version;
  source =
    pin.sources.${stdenvNoCC.hostPlatform.system}
      or (throw "wispr-flow is unsupported on ${stdenvNoCC.hostPlatform.system}");
in
stdenvNoCC.mkDerivation {
  pname = "wispr-flow";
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
    mv "$out/.unpack/Wispr Flow.app" "$out/Applications/"
    rm -rf "$out/.unpack"

    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    app="$out/Applications/Wispr Flow.app"
    # Team C9VQZ78H85 is Wispr. A valid signature from anyone else must fail.
    /usr/bin/codesign --verify --deep --strict \
      -R='anchor apple generic and certificate leaf[subject.OU] = "C9VQZ78H85"' \
      "$app"
    test -x "$app/Contents/MacOS/Wispr Flow"
    test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")" = ${lib.escapeShellArg version}
    runHook postInstallCheck
  '';

  meta = {
    description = "Wispr Flow voice dictation app";
    homepage = "https://wisprflow.ai";
    license = lib.licenses.unfree;
    platforms = [
      "aarch64-darwin"
    ];
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
