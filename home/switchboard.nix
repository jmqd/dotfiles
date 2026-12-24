{ config, lib, ... }:
{
  imports = [ ../projects/switchboard/home-module.nix ];

  # Local Rust build; follows the customCli package set toggle.
  services.switchboard = {
    enable = lib.mkDefault config.jmq.packageSets.customCli.enable;
    # `ijkl` directional navigation with `Shift-I` (`I`) entering insert mode.
    keymap = "ijkl";
    # Models that run leverage reviews on a session's commits (`SPC s l`).
    # Setting `review.auto = true` also triggers reviews automatically after
    # idle periods, calling every listed model.
    review.models = [
      "anthropic/claude-opus-5-6:medium"
      "antigravity-cli/gemini-4-neon:medium"
    ];
  };
}
