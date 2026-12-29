# Caps every CPU at 2 GHz without boost from boot on. Under a full load at
# full speed the VRMs reach their 105 °C alarm within minutes. To lift the
# cap until the next boot: sudo bin/cpu-throttle.sh off
{ pkgs, ... }:
{
  # udev may load the driver only after the cap would have been set.
  boot.kernelModules = [ "acpi_cpufreq" ];

  systemd.services.cpu-cap = {
    description = "Cap CPU frequency to protect the VRMs";
    wantedBy = [ "multi-user.target" ];
    # No user can log in, and so start a heavy job, before this has run.
    before = [ "systemd-user-sessions.service" ];
    path = [
      pkgs.coreutils
      pkgs.getconf
    ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      ExecStart = "${pkgs.runtimeShell} ${../../bin/cpu-throttle.sh} on --mhz 2000";
    };
  };
}
