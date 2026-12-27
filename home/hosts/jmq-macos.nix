{ config, pkgs, ... }:
let
  billiardCalendar = "${config.home.homeDirectory}/src/cuesports.cc/sources/billiard-calendar";
in
{
  imports = [ ../darwin ];

  home.username = "jmq";
  home.homeDirectory = "/Users/jmq";

  services.omp-phone = {
    # Off while unused; drop this line to turn it back on.
    enable = false;
    publicUrl = "https://jordans-macbook-pro-1.taild6d9b.ts.net/omp/";
    allowedTailnetUsers = [ "j@jm.dev" ];
    tailnetCapability = "jm.dev/cap/omp-phone";
  };

  # Some publishers refuse GitHub's servers, so this Mac scans their pages for
  # cuesports.cc and pushes the result. launchd runs a missed scan on wake.
  launchd.agents.billiard-calendar-collect = {
    enable = true;
    config = {
      ProgramArguments = [
        "/nix/var/nix/profiles/default/bin/nix"
        "develop"
        billiardCalendar
        "--command"
        "${billiardCalendar}/tools/collect-manual.sh"
        "--push"
      ];
      # Apple's ssh reads the GitHub key's passphrase from the Keychain.
      EnvironmentVariables.PATH = "${pkgs.git}/bin:/usr/bin:/bin:/usr/sbin:/sbin";
      StartCalendarInterval = [
        {
          Hour = 12;
          Minute = 30;
        }
      ];
      # Not "Background": on a busy Mac that starves nix before it starts.
      ProcessType = "Standard";
      StandardOutPath = "${config.home.homeDirectory}/Library/Logs/billiard-calendar-collect.log";
      StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/billiard-calendar-collect.log";
    };
  };

  # Google Workspace accounts need a project for Gemini Code Assist OAuth (omp's
  # google-gemini-cli login). Host-scoped so work tooling never defaults to it.
  home.sessionVariables.GOOGLE_CLOUD_PROJECT = "jm-dev-ws";
}
