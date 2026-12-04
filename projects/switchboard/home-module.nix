{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.switchboard;
  profileBin = "${config.home.profileDirectory}/bin";
  command = [
    "${cfg.package}/bin/switchboard"
    "--omp-bin"
    cfg.ompBin
    "--gh-bin"
    cfg.ghBin
    "--git-bin"
    cfg.gitBin
  ]
  ++ (
    if cfg.model == null then
      [ "--no-llm" ]
    else
      [
        "--model"
        cfg.model
      ]
  )
  ++ [
    "serve"
    "--port"
    (toString cfg.port)
  ];
  environment = {
    # omp and gh run helpers of their own.
    PATH = "${profileBin}:/usr/bin:/bin";
  };
in
{
  options.services.switchboard = {
    enable = lib.mkEnableOption "the switchboard page of live omp sessions and their related objects";
    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./default.nix { };
      description = "The switchboard package.";
    };
    port = lib.mkOption {
      type = lib.types.port;
      default = 8788;
      description = "Loopback port of http://switchboard.localhost.";
    };
    ompBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/omp";
      description = "The omp executable, asked which sessions are open and run as the model.";
    };
    model = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = "anthropic/claude-opus-5-5:low";
      description = ''
        Model that names and summarizes sessions, groups them, and infers Slack
        threads from pasted text. Null turns model use off.
      '';
    };
    ghBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/gh";
      description = ''
        The GitHub CLI, asked for titles and states. The profile's copy is the
        one already signed in.
      '';
    };
    gitBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/git";
      description = "The git executable, asked for each session's repository.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    # omp loads this in every session. It connects interactive ones to the
    # daemon, which is what lets the page type into them.
    home.file.".omp/agent/extensions/switchboard".source = "${cfg.package}/share/switchboard/extension";

    launchd.agents.switchboard = lib.mkIf pkgs.stdenv.hostPlatform.isDarwin {
      enable = true;
      config = {
        ProgramArguments = command;
        EnvironmentVariables = environment;
        RunAtLoad = true;
        KeepAlive = true;
        ThrottleInterval = 10;
        ProcessType = "Background";
        Umask = 63; # 0077
        StandardOutPath = "${config.home.homeDirectory}/Library/Logs/switchboard.log";
        StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/switchboard.log";
      };
    };

    systemd.user.services.switchboard = lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
      Unit.Description = "switchboard session page";
      Service = {
        ExecStart = lib.escapeShellArgs command;
        Environment = lib.mapAttrsToList (name: value: "${name}=${value}") environment;
        Restart = "on-failure";
        RestartSec = 5;
        UMask = "0077";
      };
      Install.WantedBy = [ "default.target" ];
    };
  };
}
