{ config, lib, ... }:
{
  imports = [ ../projects/switchboard/home-module.nix ];

  # A local Rust build, so it follows the switch for locally packaged CLIs.
  services.switchboard = {
    enable = lib.mkDefault config.jmq.packageSets.customCli.enable;
    # `ijkl` directional navigation with `Shift-I` (`I`) entering insert mode.
    keymap = "ijkl";
  };
}
