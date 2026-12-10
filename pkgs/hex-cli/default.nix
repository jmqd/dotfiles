# Pinned Hex CLI release binary. nixpkgs does not package it.
#
# pins/hex-cli.json holds the release asset and hash. Bump it with
# `flow pin bump hex-cli`.
#
# The binary prompts to update itself, defaulting to yes and running
# `curl https://hex.tech/install.sh | bash`. home/hosts/work-macos.nix turns
# that check off through the CLI's `update_check` setting.
{
  lib,
  stdenvNoCC,
  fetchurl,
  versionCheckHook,
}:
let
  pin = lib.importJSON ../../pins/hex-cli.json;
  inherit (pin) version;

  source =
    pin.sources.${stdenvNoCC.hostPlatform.system}
      or (throw "hex-cli: unsupported platform ${stdenvNoCC.hostPlatform.system}");
in
stdenvNoCC.mkDerivation {
  pname = "hex-cli";
  inherit version;

  src = fetchurl {
    inherit (source) url hash;
  };

  dontConfigure = true;
  dontBuild = true;
  # A Bun single-file executable: stripping or re-signing it would cut off the
  # bundled JavaScript appended to the binary.
  dontStrip = true;
  dontFixup = true;

  installPhase = ''
    runHook preInstall
    install -Dm755 hex "$out/bin/hex"
    runHook postInstall
  '';

  nativeInstallCheckInputs = [ versionCheckHook ];
  doInstallCheck = true;
  # Every run opens a log file under $HOME, which the build sandbox lacks.
  preInstallCheck = ''
    export HOME="$TMPDIR"
  '';
  versionCheckKeepEnvironment = [ "HOME" ];

  meta = {
    description = "Hex.tech command-line client (manually pinned release binary)";
    homepage = "https://learn.hex.tech/docs/api-integrations/cli";
    downloadPage = "https://github.com/hex-inc/hex-cli/releases";
    license = lib.licenses.unfree;
    mainProgram = "hex";
    platforms = builtins.attrNames pin.sources;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
}
