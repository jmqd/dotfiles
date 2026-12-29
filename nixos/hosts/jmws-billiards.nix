# Serves the billiards website and runs its searches on this machine
# (plans/remote-engine.md in the billiards repository). It listens on
# loopback only. Tailscale Serve brings it to the tailnet; that setting is
# tailscaled's own state, made once with: sudo tailscale serve --bg 8002
#
# It builds from the checkout when it starts, which takes about a minute.
# To update it, check out another commit there and restart the service.
{ config, pkgs, ... }:
let
  checkout = "/home/jmq/src/billiards-engine";
  state = "billiards-engine";
in
{
  # A search may use every core, but only those nobody else wants. Nice alone
  # would not do: system services and login sessions first share the CPUs as
  # two equal groups. So it gets a group of its own beside them.
  systemd.slices.billiards.sliceConfig.CPUWeight = "idle";

  systemd.services.billiards-engine = {
    description = "Billiards website and search engine";
    wantedBy = [ "multi-user.target" ];
    wants = [ "network-online.target" ];
    requires = [ "cpu-cap.service" ];
    after = [
      "cpu-cap.service"
      "network-online.target"
    ];
    unitConfig.ConditionPathExists = checkout;
    path = [
      config.nix.package
      pkgs.git
    ];
    serviceConfig = {
      # The profile keeps the garbage collector off the build tools.
      ExecStart = "${config.nix.package}/bin/nix develop --profile /var/lib/${state}/dev-shell -c cargo xtask web-serve --engine --public-host jmws.taild6d9b.ts.net --port 8002";
      User = "jmq";
      WorkingDirectory = checkout;
      StateDirectory = state;
      Slice = "billiards.slice";
      Restart = "on-failure";
      RestartSec = "30s";
      NoNewPrivileges = true;
      PrivateTmp = true;
      ProtectSystem = "strict";
      ReadWritePaths = [
        checkout
        "/home/jmq/.cargo"
        "/home/jmq/.cache/nix"
      ];
    };
  };
}
