{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.agent-feedback;
  hostName = "com.jmq.agent_feedback";
  hostManifest = pkgs.writeText "${hostName}.json" (
    builtins.toJSON {
      name = hostName;
      description = "Agent Feedback local note store";
      path = "${cfg.package}/bin/agent-feedback-host";
      type = "stdio";
      allowed_origins = [ "chrome-extension://${cfg.package.extensionId}/" ];
    }
  );
  browserDataDirs =
    if pkgs.stdenv.hostPlatform.isDarwin then
      [
        "Library/Application Support/Google/Chrome"
        "Library/Application Support/Chromium"
      ]
    else
      [
        ".config/google-chrome"
        ".config/chromium"
      ];
  extensionDir = "${config.home.homeDirectory}/.local/share/agent-feedback/extension";
in
{
  options.programs.agent-feedback = {
    enable = lib.mkEnableOption "the Agent Feedback Chrome extension, native host and CLI";
    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./default.nix { };
      description = "The agent-feedback package.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    home.file = lib.listToAttrs (
      map (dir: {
        name = "${dir}/NativeMessagingHosts/${hostName}.json";
        value.source = hostManifest;
      }) browserDataDirs
    );

    # Chrome stores an unpacked extension's path with symlinks resolved, and
    # does not inject content scripts that are symlinks out of the extension
    # directory. Copy real files (the package is a symlinkJoin, so dereference)
    # into a stable directory; after an update, press reload on
    # chrome://extensions.
    home.activation.agentFeedbackExtension = lib.hm.dag.entryAfter [ "writeBoundary" ] ''
      run mkdir -p ${lib.escapeShellArg extensionDir}
      run ${pkgs.rsync}/bin/rsync --recursive --copy-links --checksum --delete \
        --chmod=Du=rwx,Dgo=rx,Fu=rw,Fgo=r \
        ${cfg.package}/share/agent-feedback/extension/ ${lib.escapeShellArg extensionDir}/
    '';
  };
}
