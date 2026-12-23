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
    "--agy-bin"
    cfg.agyBin
    "--gemini-bin"
    cfg.geminiBin
    "--claude-bin"
    cfg.claudeBin
    "--claude-acp-bin"
    cfg.claudeAcpBin
    "--gh-bin"
    cfg.ghBin
    "--git-bin"
    cfg.gitBin
    "--trueflow-bin"
    cfg.trueflowBin
    "--editor-bin"
    cfg.editorBin
    "--keymap"
    cfg.keymap
  ]
  ++ lib.concatLists (
    lib.mapAttrsToList (lhs: rhs: [
      "--bind"
      "${lhs}=${rhs}"
    ]) cfg.extraBindings
  )
  ++ lib.concatLists (
    lib.mapAttrsToList (id: t: [
      "--transform"
      "${id}|${t.name}=${t.prompt}"
    ]) cfg.transforms
  )
  ++ lib.concatLists (
    lib.mapAttrsToList (id: p: [
      "--pipeline"
      "${id}|${p.name}=${lib.concatStringsSep "," p.steps}"
    ]) cfg.pipelines
  )
  ++ (
    if cfg.model == null then
      [ "--no-llm" ]
    else
      [
        "--model"
        cfg.model
      ]
      ++ [
        "--project-model"
        (if cfg.projectModel != null then cfg.projectModel else cfg.model)
      ]
      ++ lib.optionals (cfg.suggestModel != null) [
        "--suggest-model"
        cfg.suggestModel
      ]
  )
  ++ [
    "--orchestrator-harness"
    cfg.orchestrator.harness
  ]
  ++ lib.optionals (cfg.orchestrator.model != null) [
    "--orchestrator-model"
    cfg.orchestrator.model
  ]
  ++ lib.optionals (cfg.orchestrator.cwd != null) [
    "--orchestrator-cwd"
    cfg.orchestrator.cwd
  ]
  ++ lib.concatMap (model: [
    "--review-model"
    model
  ]) cfg.review.models
  ++ lib.optional cfg.review.auto "--review-auto"
  ++ lib.optionals (cfg.review.brief != null) [
    "--review-brief"
    cfg.review.brief
  ]
  ++ lib.optional (!cfg.review.queue) "--no-review-queue"
  ++ [
    "serve"
    "--port"
    (toString cfg.port)
  ];
  environment = {
    # omp, gh, lsof (/usr/sbin on Darwin) and spawned ACP coding agents run user/system helpers.
    PATH = lib.concatStringsSep ":" [
      profileBin
      "${config.home.homeDirectory}/.local/bin"
      "${config.home.homeDirectory}/.cargo/bin"
      "/run/current-system/sw/bin"
      "/nix/var/nix/profiles/default/bin"
      "/opt/homebrew/bin"
      "/usr/local/bin"
      "/usr/bin"
      "/bin"
      "/usr/sbin"
    ];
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
    enableDesktop = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Install switchboard-desktop onto PATH alongside the daemon.";
    };
    desktopPackage = lib.mkOption {
      type = lib.types.package;
      default = cfg.package.desktop or (pkgs.callPackage ./desktop { switchboard = cfg.package; });
      defaultText = lib.literalExpression "config.services.switchboard.package.desktop";
      description = "Dedicated desktop WebView wrapper package placed on PATH.";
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
    agyBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/agy";
      description = "The Antigravity CLI executable used for ACP sessions.";
    };
    geminiBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/gemini";
      description = "The Gemini CLI executable used for ACP sessions.";
    };
    claudeBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/claude";
      description = "The Claude Code executable asked which sessions are open.";
    };
    claudeAcpBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/claude-code-acp";
      description = ''
        The ACP adapter for Claude Code, run to resume, fork and start Claude
        sessions from the page. This module does not install it; without it
        those actions fail and Claude sessions are read only.
      '';
    };
    editorBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/emacsclient";
      description = "Editor client invoked for local file jumps.";
    };
    keymap = lib.mkOption {
      type = lib.types.enum [
        "hjkl"
        "ijkl"
      ];
      default = "hjkl";
      description = ''
        Modal navigation preset. `hjkl` binds `i` to insert; `ijkl` binds
        `i`/`j`/`k`/`l` to up/left/down/right and `I` (`Shift-I`) to insert.
      '';
    };
    extraBindings = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = "Per-key overrides (`normal:<keys>` or `leader:<keys>` -> command or `none`).";
    };
    transforms = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { name, ... }:
          {
            options = {
              name = lib.mkOption {
                type = lib.types.str;
                default = name;
                description = "Display name of the prompt transform step.";
              };
              prompt = lib.mkOption {
                type = lib.types.str;
                description = "System instruction applied during this transform step.";
              };
            };
          }
        )
      );
      default = { };
      description = "Named out-of-band prompt transform steps merged with built-in transforms.";
    };
    pipelines = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { name, ... }:
          {
            options = {
              name = lib.mkOption {
                type = lib.types.str;
                default = name;
                description = "Display name of the prompt transform pipeline.";
              };
              steps = lib.mkOption {
                type = lib.types.listOf lib.types.str;
                description = "Ordered list of transform step ids run sequentially.";
              };
            };
          }
        )
      );
      default = { };
      description = "Named out-of-band prompt transform pipelines.";
    };
    model = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = "anthropic/claude-opus-5-6:low";
      description = ''
        Model that names and summarizes sessions, picks main objects, and infers
        Slack threads from pasted text. Null turns all model use off.
      '';
    };
    projectModel = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = "anthropic/claude-sonnet-5-6:low";
      description = ''
        Model that compiles open sessions and pull requests into projects and
        writes project dashboards. Null falls back to `model`. Not asked when
        `model` is null.
      '';
    };
    suggestModel = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "anthropic/claude-haiku-5-5:off";
      description = ''
        Model that suggests what to type into a box, such as what to review.
        Someone is waiting on its answer. Null asks `model`. A smaller model
        answers sooner, and more often with a reply that cannot be read, so
        that nothing is suggested that time.
      '';
    };
    orchestrator = {
      harness = lib.mkOption {
        type = lib.types.enum [
          "omp"
          "claude"
          "gemini"
          "agy"
        ];
        default = "omp";
        description = ''
          Agent harness hosting Switchboard's dedicated orchestrator session
          (`SPC \``). Switchboard exposes itself to this session over MCP
          (`switchboard mcp`).
        '';
      };
      model = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "anthropic/claude-opus-5-6:medium";
        description = ''
          Optional model override for the Switchboard orchestrator session.
          Null uses the harness's configured default model.
        '';
      };
      cwd = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = ''
          Optional extra workspace directory added to the orchestrator session
          via `--add-dir` alongside its private `$STATE_DIR/orchestrator` dir.
        '';
      };
    };
    review = {
      queue = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Look at open sessions' commits in the background and list the
          sessions with work that waits to be read. This runs git and
          trueflow in each session's working tree whenever its head moves.
        '';
      };
      models = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        example = [
          "anthropic/claude-opus-5-6:medium"
          "antigravity-cli/gemini-4-neon:medium"
        ];
        description = ''
          Models that read a session's commits and pick the few decisions a
          human should judge. Each reads alone, with tools that read and
          none that write, and the first that answers merges what they
          return. A reading is one model call for each of them and one more
          to merge. An empty list turns readings off, as a null `model`
          does.
        '';
      };
      auto = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Have the models read a session's own branch once the session has
          been quiet for three minutes, without being asked, and at most
          once in half an hour for one branch. Without it a reading is made
          when the page asks for one.
        '';
      };
      brief = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = ''
          The brief every reader is given. Null takes the leverage-review
          skill's, `~/.omp/agent/skills/leverage-review/brief.md`.
        '';
      };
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
    trueflowBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/trueflow";
      description = ''
        trueflow, asked which blocks of a session's commits have no approval
        and given the verdicts. This module does not install it; without it
        the Review tab says trueflow could not be run.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ] ++ lib.optional cfg.enableDesktop cfg.desktopPackage;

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
        # Interactive QoS prevents macOS from throttling spawned ACP agents & builds onto E-cores.
        ProcessType = "Interactive";
        Umask = 63; # 0077
        StandardOutPath = "${config.home.homeDirectory}/Library/Logs/switchboard.log";
        StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/switchboard.log";
      };
    };

    systemd.user.services.switchboard = lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
      Unit.Description = "switchboard session page";
      Service = {
        ExecStart = "${pkgs.writeShellScript "switchboard-serve" "exec ${lib.escapeShellArgs command}"}";
        Environment = lib.mapAttrsToList (name: value: "${name}=${value}") environment;
        Restart = "on-failure";
        RestartSec = 5;
        UMask = "0077";
      };
      Install.WantedBy = [ "default.target" ];
    };
  };
}
