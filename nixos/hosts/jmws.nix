{
  config,
  lib,
  pkgs,
  ...
}:
let
  enableTexliveOrgPdf = false;
  vncAllowedTailnetIpv4 = [
    # Jordan's MacBook Pro
    "100.125.227.125"
    # iphone-15
    "100.106.214.30"
  ];
  # Appended to nixos-fw, so each firewall reload rebuilds them, ahead of
  # its final refuse rule.
  tailnetAllowRules =
    port: addrs:
    lib.concatMapStringsSep "\n" (
      addr:
      "iptables -w -A nixos-fw -i tailscale0 -p tcp --dport ${toString port} -s ${addr}/32 -j nixos-fw-accept"
    ) addrs;

  texliveOrgPdf = pkgs.texliveSmall.withPackages (
    # Enough for normal Org LaTeX/PDF export, latexmk workflows, and CJK
    # documents via LuaLaTeX/XeLaTeX without pulling in scheme-full's multi-GB
    # closure.
    ps: with ps; [
      latexmk
      collection-luatex
      collection-xetex
      collection-langcjk
      fontspec
      unicode-math
      xecjk
      ctex
      luatexja
    ]
  );
in
{
  imports = [
    ../hardware-configuration.nix
    ./jmws-nas.nix
    ./jmws-thermal.nix
  ];

  # Use the systemd-boot EFI boot loader.
  boot.loader.systemd-boot.enable = true;
  # The 253 MiB ESP fits about five kernel+initrd pairs (~43 MiB each).
  # Four entries plus the new one written during install stays under that.
  boot.loader.systemd-boot.configurationLimit = 4;
  boot.loader.efi.canTouchEfiVariables = true;

  networking.hostName = "jmws";

  time.timeZone = "Asia/Tokyo";

  # Homelab CA for https://*.internal; name-constrained to the home network.
  security.pki.certificateFiles = [ ../../pki/homelab-ca.crt ];

  nix.gc = {
    automatic = true;
    dates = "weekly";
    options = "--delete-older-than 90d";
  };

  nix.optimise = {
    automatic = true;
    dates = [ "weekly" ];
  };

  nix.channel.enable = false;

  # Something required for i3.
  environment.pathsToLink = [ "/libexec" ];

  nix.settings = {
    auto-optimise-store = false;
    allowed-users = [ "@wheel" ];
    trusted-users = [
      "@wheel"
    ];
    experimental-features = [
      "nix-command"
      "flakes"
    ];
    builders-use-substitutes = true;
    connect-timeout = 5;
    download-buffer-size = 536870912;
    fallback = true;
    http-connections = 50;
    keep-derivations = true;
    keep-outputs = true;
    max-free = 30 * 1024 * 1024 * 1024;
    max-substitution-jobs = 32;
    min-free = 10 * 1024 * 1024 * 1024;
  };
  nixpkgs.config = {
    allowUnfree = true;
  };

  fonts.packages = with pkgs; [
    noto-fonts
    noto-fonts-cjk-sans-static
    noto-fonts-cjk-serif-static
    noto-fonts-color-emoji
    corefonts
    jetbrains-mono
  ];

  security.pam.loginLimits = [
    {
      domain = "*";
      type = "soft";
      item = "nofile";
      value = "16384";
    }
  ];

  services.openssh = {
    enable = true;
    openFirewall = false;
    settings = {
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      PermitRootLogin = "no";
      # Hybrid post-quantum key exchange only, so recorded sessions stay
      # confidential against a future quantum computer. Every client
      # that logs in here runs OpenSSH 10 or newer.
      KexAlgorithms = [
        "mlkem768x25519-sha256"
        "sntrup761x25519-sha512"
        "sntrup761x25519-sha512@openssh.com"
      ];
    };
    # No RSA host key. Clients pin ed25519; the hybrid ML-DSA key serves
    # clients that enable ssh-mldsa44-ed25519 (OpenSSH 10.6 or newer).
    hostKeys = [
      {
        path = "/etc/ssh/ssh_host_ed25519_key";
        type = "ed25519";
      }
      {
        path = "/etc/ssh/ssh_host_mldsa44_ed25519_key";
        type = "mldsa44-ed25519";
      }
    ];
    # Only keys declared in this file grant access; ~/.ssh/authorized_keys
    # is ignored.
    authorizedKeysInHomedir = false;
  };
  services.tailscale = {
    enable = true;
    # jmws is an exit node and advertises a subnet route.
    useRoutingFeatures = "both";
    # With the default netfilter mode, tailscaled inserts its ts-input
    # chain at the top of INPUT, and that chain accepts everything arriving
    # on tailscale0, so NixOS rules for the tailnet held only while they
    # happened to sit above it. nodivert keeps tailscaled out of
    # INPUT/FORWARD/POSTROUTING and leaves the NixOS firewall in charge.
    # Peerapi (Taildrop, exit-node DNS) is answered by tailscaled's
    # netstack before the kernel firewall sees it.
    extraSetFlags = [ "--netfilter-mode=nodivert" ];
    # ts-input also accepted tailscaled's WireGuard port; without it,
    # peers that would connect directly fall back to DERP relays.
    openFirewall = true;
  };
  # tailscaled's ts-postrouting chain masqueraded exit-node and subnet-route
  # traffic; nodivert unhooks it, so NAT forwarded tailnet traffic here.
  networking.nat = {
    enable = true;
    enableIPv6 = true;
    internalInterfaces = [ "tailscale0" ];
  };
  # The tailnet policy decides which peers reach jmws; this firewall
  # also limits them to SSH, VNC and (in jmws-nas.nix) NFS, so a policy
  # mistake does not expose every listening port.
  networking.firewall = {
    interfaces.tailscale0.allowedTCPPorts = [ 22 ];
    extraCommands = tailnetAllowRules 5900 vncAllowedTailnetIpv4;
  };
  services.timesyncd.enable = true;

  services.displayManager.defaultSession = "none+i3";
  services.xserver = {
    enable = true;
    desktopManager = {
      xterm.enable = false;
    };
    windowManager.i3 = {
      enable = true;
      extraPackages = with pkgs; [
        dmenu
        i3status
        i3lock
        i3wsr
      ];
    };
  };

  virtualisation = {
    libvirtd = {
      enable = true;
      qemu = {
        swtpm.enable = true;
      };
    };
    spiceUSBRedirection.enable = true;
  };
  services.spice-vdagentd.enable = true;

  boot.kernelModules = [ "v4l2loopback" ];
  boot.extraModulePackages = [ config.boot.kernelPackages.v4l2loopback.out ];

  boot.extraModprobeConfig = ''
    options kvm_amd nested=1
    options kvm ignore_msrs=1
    options v4l2loopback exclusive_caps=1 card_label="Virtual Camera"
  '';

  hardware.nvidia = {
    open = true;
    modesetting.enable = true;
    nvidiaSettings = true;
    package = config.boot.kernelPackages.nvidiaPackages.stable;
  };

  users.users.jmq = {
    isNormalUser = true;
    extraGroups = [
      "wheel"
      "libvirtd"
      "input"
      "audio"
      "ydotool"
    ];
    shell = pkgs.zsh;
    # The Mac workstation's key, for deploying and checking jmws over the
    # tailnet (the homelab's glass also depends on jmws's NAS).
    openssh.authorizedKeys.keys = [
      # Hybrid ML-DSA-44 + Ed25519 (post-quantum), preferred by the Mac's
      # ssh config. The Ed25519 key stays as a fallback.
      "ssh-mldsa44-ed25519 AAAAE3NzaC1tbGRzYTQ0LWVkMjU1MTkAAAVAajEDZvhtRIPczqSNOn85D+e9vCLLjFczS9u7oCeG7P91D7aVQ/ielEtcbaVQPRdF4OLilycOC1LC9gaAPysDP6unmoJKDQOIwXO1NXZ25NT24wWEN43mF3nZJ1ROMtwFNVOtypYxElfrzb+bT/kwrFrgBXqDaK1Wu+Pd5eFjmtEQQKNPuPd+79vjtpj2d6vM4MQ+ZeyMVKSPyar+0SVeXvU/r3fxv9NoE5mya+t9soruumzYIFrQaLjSOLN2wejutlSPv49V3foBRy9qbXUYNddy7kZP7oEsc8u4acfrrt/zDBcbnff71JuA1PmUTVE5xkkOvcfTjKd26PwO0DMKkPfDqyEEG10dS0zMqESVGwmlbWsHJZL2gyrbmQg+INXA832JyOKgCUFStQCVbDeBoP5GucEEciM/3Xi6PHbSr9YFF9Ox1lhydhug4q+Vfa4z19FzMDE6NLH8dH47N8/gFhdwGI3tcsiLZ6FymP8p/ZYKv+HyeBxPWmWdWtD/WEwmOA9Ytn0C+iFNzjWLzfQPgYSlaqkn3IY+sKpQFmHXXuVEheOrjUaFEYq2QgO6Ot3I7rmCi0SCzG3Pfl3rfapL2UjEXzx79yATgpKHQiQzhjscY0z1iWHqufc0RYPj9jl+9lunrPM6dCUaEkTO8C5pG3Vl4zGzBazmNjsmHyb2fN3lT1bbFRTXL0YgfqVS+oHJekhAr6aNO9AYBPHIuOyMqlm3ixTkBesigtfAZ4nCeCK38QeuPSTH0W1MoBq5rSGHXnUKDtKzFOJrzs2RDlpi4cnNjBr9+GoFnCSZkw4TuHnLU4TFTWgKFYG5g04Fr45FxYWxgXprzjT6Q+W5EQ0wrBfV7clSzAgY3BauwBBh9GPnGvrvapAgmjA0P/gndWwgLebpVKYqTGhdNzavwzyEf6rG4f8710sZspqDTjF29KqVkJiztabtUfCxaqbz2ZTxdptkbzzSopEuMM3sbQnKpb2O21U1TbnjscdN+GCnQZWsx3ntnx3+AhhxpL4Hjc6EyddkAZMEGYS1RrCD3OafPuReuMcq11DaqXgjP9aftN6f8la1qnp0ODvfARWXp2SgpLWYy2otRGrL3GF4b9a46TRc4Dd/wFX6mKNUtAFGhkrsD/s8CwWpUS0ialg7OvqZG4hKNmwSBmKC4w/NLpMT3uWEfSDPAKDb2WZ3Z7wTLqaZva3WpCfUgzwOcJopZuOaEa/6ULpc+SS91yNu27J1GVqHGYDDa2itXBvfdlJ+19V/HZN6UNYWJDU1UrObRxzClBLPFPPZVMG+8TUPVQBYtPaYqf8Xjxp6ua+lHV091H9e9LqyOxi9lzR/SdDnl4HWqVd00jp4l8LnDZLZ2jcgtUK+u1GEfDk8+fs3Nk5kVeW5EsFGCVtrB9FLCfhUYiQVX6bqyU47z3T9HqN+MgDm2b6WfnnzQQGo2cSws5nwFTaqCbaYUW54kZm8pHis0TzgE9Oe0J2fFwSkObGK5w96K1WJcvnMW+tatRLNHN7bI/sEycfurW5FZAh4C09JF5PPmxcmkXDdAj8PsT8CtXIqbTWNX9tOX/43a2yC+00MuHMuI41UA6kxUFTXRitCbMqBSbQEFzztU4tLn7JBqKwGnc4BCDESfGoGXo16YqmVhjyXimeFTaW0xso67+RPeaFuYr7Rv+gHgP+8LhhDc4xAJlqOzy/YI8TkQRMdKk29eMHZf+gSc4TB7a3W09blJoJGRvSf1jmkqwRfy0hrHX/SrscpNolPTg5mYqVocR3hxJhAH0xepEH2LJ7NsDt6LLs7 j@jm.dev"
      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbIEICd9sWrub0CxLzE3DJQfr+x+r8fO3ZlhCj5rVgp j@jm.dev"
    ];
  };

  environment.systemPackages =
    (with pkgs; [
      # system admin / linux core
      lshw
      pciutils
      vim
      git
      read-edid
      nmap
      arp-scan
      fontconfig
      freetype
      expat
      mesa-demos
      ipmitool
      inetutils
      nixos-anywhere
      inxi
      openssl
      openssl.dev
      vlc
      isync
      offlineimap
      bandwhich
      lemmeknow
      terraform

      # wine and gaming deps
      gimp
      socat
      spice
      spice-gtk
      spice-protocol
      virtio-win
      win-spice
      adwaita-icon-theme
      libgudev
      libvdpau
      dxvk
      krb5
      obs-studio

      # development toolchain
      emscripten
      efibootmgr
      certbot
      gnumake
      dig
      udev
      systemd
      gcc
      gccgo
      bazel
      flyctl
      gdb
      poetry
      clang
      trunk
      vultr-cli

      libGLU
      libGL

      (python3.withPackages (
        ps: with ps; [
          openai
          requests
          boto3
          pyflakes
          black
          isort
          pipenv
          pytest
        ]
      ))
      # others
      languagetool
    ])
    ++ (if enableTexliveOrgPdf then [ texliveOrgPdf ] else [ ]);

  programs.nix-ld.enable = true;
  programs.nix-ld.libraries = with pkgs; [
    gcc.cc.libgcc
    stdenv.cc.cc.lib
  ];

  programs.steam.enable = true;
  programs.dconf.enable = true;
  programs.zsh.enable = true;
  programs.ydotool.enable = true;
  programs.yubikey-manager.enable = true;
  security.doas.enable = true;
  security.rtkit.enable = true;
  services.pipewire = {
    enable = true;
    alsa.enable = true;
    alsa.support32Bit = true;
    pulse.enable = true;
  };

  hardware.graphics = {
    enable = true;
    enable32Bit = true;
  };
  services.xserver.videoDrivers = [ "nvidia" ];

  system.stateVersion = "25.05";
}
