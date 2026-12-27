{
  config,
  lib,
  pkgs,
  ...
}:
let
  package = pkgs.callPackage ../../pkgs/rex { };
  # copyApps' copy, not the store's. Rex opens the app its CLI is bundled
  # with, and the in-app updater replaces the bundle, CLI included.
  installedCli = "${config.home.homeDirectory}/Applications/Home Manager Apps/Rex.app/${package.cliPath}";
  cli = pkgs.writeShellScriptBin "rex" ''
    exec ${lib.escapeShellArg installedCli} "$@"
  '';
in
{
  home.packages = [
    package
    cli
  ];

  home.sessionVariables.TERMINAL = "rex";
}
