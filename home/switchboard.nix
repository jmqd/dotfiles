{ config, lib, ... }:
{
  imports = [ ../projects/switchboard/home-module.nix ];

  # A local Rust build, so it follows the switch for locally packaged CLIs.
  services.switchboard = {
    enable = lib.mkDefault config.jmq.packageSets.customCli.enable;
    # `ijkl` directional navigation with `Shift-I` (`I`) entering insert mode.
    keymap = "ijkl";
    # Who reads a session's commits for the decisions that need a human, as
    # the leverage-review skill does. `SPC s l` on a session's review asks
    # for a reading; `review.auto` also has a session's own branch read once
    # it goes quiet, at most once in half an hour per branch. Each reading
    # is a call to both models.
    review.models = [
      "anthropic/claude-opus-5-5:medium"
      "antigravity-cli/gemini-4-neon:medium"
    ];
    review.auto = true;
  };
}
