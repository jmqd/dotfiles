{
  lib,
  pkgs,
  localPkgs,
  ...
}:
{
  # Corporate TLS inspection CAs often live only in the keychain or in
  # /etc/ssl/cert.pem; a pinned bundle would break CLI and Nix fetches.
  jmq.tls.enable = lib.mkDefault false;

  # This profile inherits the personal Mac's publicUrl, whose hostname and
  # WebAuthn origin never match here, so nobody could sign in.
  services.omp-phone.enable = false;

  # A personal project; its checkout does not exist here.
  launchd.agents.billiard-calendar-collect.enable = lib.mkForce false;

  jmq.xcode.enable = false;

  # Makes a plain `hm-switch` / `just switch` pick #work-macos-aarch64.
  home.sessionVariables.HM_PROFILE = "work";

  # The personal Mac's GCP project would become the silent default for work
  # Google tooling (client libraries, Terraform, gemini-cli).
  home.sessionVariables.GOOGLE_CLOUD_PROJECT = lib.mkForce null;

  home.packages = [
    localPkgs.hex-cli
    localPkgs.turso-merge-pr
  ];

  # hex's update prompt defaults to yes and pipes an unpinned install script
  # into bash; pins/hex-cli.json is the only version source. The setting
  # lives in a config file that `hex auth login` also writes, so Home Manager
  # cannot own the file.
  home.activation.disableHexUpdateCheck = lib.hm.dag.entryAfter [ "installPackages" ] ''
    hex=${lib.getExe localPkgs.hex-cli}
    if [[ "$("$hex" --json config get update_check </dev/null | ${lib.getExe pkgs.jq} -r .update_check)" != false ]]; then
      run "$hex" --quiet config set update_check false </dev/null
    fi
  '';
}
