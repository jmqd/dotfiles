{ config, lib, ... }:
{
  imports = [ ../projects/agent-feedback/home-module.nix ];

  # A local Rust build, so it follows the switch for locally packaged CLIs.
  programs.agent-feedback.enable = lib.mkDefault config.jmq.packageSets.customCli.enable;
}
