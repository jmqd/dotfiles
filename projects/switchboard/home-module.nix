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
  ++ lib.optionals (cfg.plansDir != null) [
    "--plans-dir"
    cfg.plansDir
  ]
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
    enable = lib.mkEnableOption "the Switchboard daemon for live agent sessions and related objects";
    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./default.nix { };
      description = "The Switchboard package.";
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
      description = "Desktop WebView wrapper package installed onto PATH.";
    };
    port = lib.mkOption {
      type = lib.types.port;
      default = 8788;
      description = "Loopback port for http://switchboard.localhost.";
    };
    ompBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/omp";
      description = "Path to the omp executable used to check session leases and run model calls.";
    };
    agyBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/agy";
      description = "Path to the Antigravity CLI executable used for ACP sessions.";
    };
    geminiBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/gemini";
      description = "Path to the Gemini CLI executable used for ACP sessions.";
    };
    claudeBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/claude";
      description = "Path to the Claude Code executable used to list open sessions.";
    };
    claudeAcpBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/claude-code-acp";
      description = ''
        Path to the Claude Code ACP adapter used to start, resume, and fork
        Claude sessions from the web UI. This module does not install the
        adapter; without it, those actions fail and Claude sessions remain
        read-only.
      '';
    };
    editorBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/emacsclient";
      description = "Editor command used to open local files.";
    };
    keymap = lib.mkOption {
      type = lib.types.enum [
        "hjkl"
        "ijkl"
      ];
      default = "hjkl";
      description = ''
        Modal keyboard navigation preset. `hjkl` binds `i` to insert mode;
        `ijkl` binds `i`/`j`/`k`/`l` to up, left, down, and right, and `I`
        (`Shift-I`) to insert mode.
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
                description = "Ordered list of transform step IDs run sequentially.";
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
        Model used to name and summarize sessions, pick primary objects, and
        infer Slack threads from pasted text. Setting this to null disables
        all model calls.
      '';
    };
    projectModel = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = "anthropic/claude-sonnet-5-6:low";
      description = ''
        Model used to group open sessions and pull requests into projects and
        generate project dashboards. Defaults to `model` when null, and is
        not used when `model` is null.
      '';
    };
    suggestModel = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "anthropic/claude-haiku-5-5:off";
      description = ''
        Optional model used for interactive suggestions, such as review-scope
        prompts. Defaults to `model` when null. Smaller models respond faster
        but fail JSON parsing more often, which omits suggestions for that
        request.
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
          Agent harness that runs the Switchboard orchestrator session
          (`SPC \``). Switchboard exposes its API to this session over MCP
          (`switchboard mcp`).
        '';
      };
      model = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "anthropic/claude-opus-5-6:medium";
        description = ''
          Optional model override for the Switchboard orchestrator session.
          When null, the session uses the harness default model.
        '';
      };
      cwd = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = ''
          Optional extra workspace directory passed to the orchestrator session
          with `--add-dir`, in addition to `$STATE_DIR/orchestrator`.
        '';
      };
    };
    review = {
      queue = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Scan open session commits in the background and list sessions with
          unreviewed work. This runs git and trueflow in each session's working
          tree whenever HEAD changes.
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
          Models used for leverage reviews of session commits. Each model
          inspects the repository independently with read-only tools, and the
          first model to finish merges their findings. Each review makes one
          call per model plus one merge call. An empty list or a null `model`
          disables leverage reviews.
        '';
      };
      auto = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Run leverage reviews automatically on a session's branch after three
          minutes of inactivity, at most once every 30 minutes per branch.
          When false, leverage reviews run only on demand.
        '';
      };
      brief = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = ''
          Path to the review brief passed to each review model. When null,
          Switchboard uses `~/.omp/agent/skills/leverage-review/brief.md`.
        '';
      };
    };
    plansDir = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "/home/me/notes/plans";
      description = ''
        Directory for plans of repositories you do not own, kept outside every
        repository so they are never published. When null, Switchboard uses
        `$STATE_DIR/plans`. Plans of your own repositories are read from each
        repository's `plans/` directory.
      '';
    };
    ghBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/gh";
      description = ''
        Path to the GitHub CLI executable used to fetch pull request and issue
        metadata. Defaults to the profile binary, which uses the signed-in
        credentials.
      '';
    };
    gitBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/git";
      description = "Path to the git executable used to inspect session repositories and worktrees.";
    };
    trueflowBin = lib.mkOption {
      type = lib.types.str;
      default = "${profileBin}/trueflow";
      description = ''
        Path to the trueflow executable used to list unapproved code blocks and
        record review verdicts. This module does not install trueflow; without
        it, the Review tab reports that trueflow could not be run.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ] ++ lib.optional cfg.enableDesktop cfg.desktopPackage;

    # omp loads this extension in every session to connect interactive sessions to the daemon.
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
      Unit.Description = "Switchboard session daemon";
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
