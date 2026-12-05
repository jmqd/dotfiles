{
  config,
  lib,
  pkgs,
  pkgsPreGcc16,
  ...
}:
let
  # Keep expensive local-build packages out of the baseline switch path.
  # Flip these to true on machines that explicitly want them.
  enableMise = false;
  enableTexliveOrgPdf = true;

  berkleyMono = pkgs.callPackage ../pkgs/berkley-mono { };
  spotifyExport = pkgs.callPackage ../projects/spotify-export { };
  texliveOrgPdf = pkgs.texliveSmall.withPackages (
    # Enough for normal Org LaTeX/PDF export, latexmk workflows, and CJK
    # documents via LuaLaTeX/XeLaTeX without pulling in scheme-full's multi-GB
    # closure. The packages after luatexja are what Org's default preamble
    # and resume.org need beyond texliveSmall.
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
      capt-of
      enumitem
      marvosym
      preprint
      sourceserifpro
      tex-gyre
      titlesec
      wrapfig
    ]
  );
  aspellWithDicts = pkgs.aspellWithDicts (dicts: [ dicts.en ]);
  misePackage =
    if pkgs.stdenv.hostPlatform.isDarwin then
      (pkgs.mise.override {
        # Keep mise from pulling in a second, default direnv build whose tests
        # can hang on Darwin. Reuse the Home Manager direnv package instead.
        direnv = config.programs.direnv.package;
      }).overrideAttrs
        (_old: {
          # Avoid a long Rust test phase for this locally rebuilt package.
          doCheck = false;
        })
    else
      pkgs.mise;
in
{
  imports = [
    ./agent-feedback.nix
    ./direnv.nix
    ./emacs.nix
    ./env.nix
    ./files.nix
    ./flow-search.nix
    ./gpg.nix
    ./git.nix
    ./omp-phone.nix
    ./postgresql.nix
    ./nas.nix
    ./nix.nix
    ./npm.nix
    ./rust.nix
    ./ssh.nix
    ./switchboard.nix
    ./tmux.nix
    ./tls.nix
    ./trueflow.nix
    ./yubikey.nix
    ./wezterm.nix
    ./zsh.nix
  ];

  home.stateVersion = "25.05";
  programs.home-manager.enable = true;
  fonts.fontconfig.enable = true;
  jmq.yubikey = {
    enable = true;
    # Enforcement swaps or deletes OTP slots, so it targets this key only, never
    # whichever key happens to be plugged in.
    serial = (import ./yubikeys.nix).yubikey-36766394.serial;
    otp.longPressOnly.enforceOnActivation = true;
  };

  # Home Manager's generated option manpage currently triggers a Nix string-context
  # warning via nixosOptionsDoc. Disable only that generated HM manpage; package
  # manpages remain available.
  manual.manpages.enable = false;

  # Shared baseline tools available across platforms.
  home.packages =
    (with pkgs; [
      berkleyMono
      spotifyExport
      age
      # antigravity-cli (agy) is the manually pinned package in flake.nix
      # (mkAntigravityCliPkg / pkgs/antigravity-cli), installed via
      # mkHomePackagesModule like claude-code.
      aspellWithDicts
      awscli2
      basedpyright
      bottom
      broot
      cargo-sweep
      # claude-code is provided by the manually pinned package in flake.nix
      # (mkClaudeCodePkg / pkgs/claude-code), which tracks upstream ahead of
      # nixpkgs. See home.packages wired in via mkHomePackagesModule.
      clang-tools
      cloc
      cmake
      curl
      difftastic
      entire
      fd
      flock
      fq
      gawk
      gh
      git-lfs
      gogcli
      gopls
      gnuplot
      graphviz
      imagemagick
      jq
      just
      lefthook
      languagetool
      lldb
      nil
      nix-diff
      noto-fonts-cjk-sans-static
      noto-fonts-cjk-serif-static
      pandoc
      p7zip
      pkg-config
      plantuml
      pnpm
      procs
      protobuf
      ripgrep
      rustup
      samply
      slackdump
      sops
      shellcheck
      shfmt
      sqlite
      supabase-cli
      tealdeer
      tree-sitter
      typescript-language-server
      unzip
      uv
      wget
      zig
      zip
      zls
      zola
    ])
    ++ lib.optionals enableMise [ misePackage ]
    ++ lib.optionals enableTexliveOrgPdf [ texliveOrgPdf ]
    ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux (
      with pkgs;
      [
        # Linux observability and tracing, Brendan Gregg style: perf, ftrace,
        # eBPF, flame graphs, and the classic first-response CLI tools.
        bcc
        bpftrace
        flamegraph
        ltrace
        perf
        (lib.lowPrio perf-tools)
        strace
        sysstat
        trace-cmd

        # CPU, memory, and allocator profilers.
        gdb
        gperftools
        heaptrack
        valgrind

        # Benchmarking and load generation.
        fio
        hyperfine
        iperf3
        stress-ng

        # I/O, network, power, and topology inspection.
        blktrace
        ethtool
        hwloc
        iftop
        iotop
        nethogs
        numactl
        powertop
        tcpdump

        # Compiler, ELF, DWARF, and post-link analysis.
        # The clang wrapper (rust.nix) also ships ld, as and ar, and both
        # wrappers default to priority 10; keep binutils' copies.
        (lib.hiPrio binutils)
        elfutils
        llvmPackages.bolt
        llvmPackages.llvm
        pahole

        # Rust application profiling and code-size analysis.
        cargo-bloat
        cargo-criterion
        cargo-flamegraph
        cargo-llvm-lines
        cargo-show-asm

        linuxPackages.cpupower
      ]
    )
    ++ lib.optionals (pkgs.stdenv.hostPlatform.isLinux && pkgs.stdenv.hostPlatform.isx86_64) (
      with pkgs;
      [
        linuxPackages.turbostat
        msr-tools
      ]
    )
    ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux (
      with pkgs;
      [
        # Security reconnaissance and network discovery.
        amass
        arp-scan
        dnsutils
        masscan
        mtr
        netcat-openbsd
        nmap
        rustscan
        sherlock
        socat
        subfinder
        theharvester
        traceroute
        whois

        # Web, TLS, and attack-surface assessment.
        dnsx
        exploitdb
        feroxbuster
        ffuf
        gau
        gobuster
        httpx
        katana
        naabu
        nikto
        nuclei
        nuclei-templates
        sqlmap
        sslscan
        testssl
        wafw00f
        waybackurls
        whatweb

        # Packet, protocol, and traffic analysis.
        bettercap
        mitmproxy
        netsniff-ng
        ngrep
        python3Packages.scapy
        termshark
        (lib.lowPrio wireshark-cli)

        # Secrets, supply-chain, cloud, and container scanning.
        conftest
        cosign
        detect-secrets
        dive
        gitleaks
        go-containerregistry
        grype
        kube-bench
        kubeaudit
        kubescape
        osv-scanner
        # Hydra has no aarch64-linux prowler on unstable yet; see flake.nix.
        (if pkgs.stdenv.hostPlatform.system == "aarch64-linux" then pkgsPreGcc16.prowler else prowler)
        semgrep
        slsa-verifier
        syft
        trivy
        trufflehog
        zizmor

        # Host audit and malware triage.
        audit
        (lib.lowPrio bubblewrap)
        clamav
        lynis
        openscap
        osquery
        ssh-audit
        vulnix
        yara

        # Forensics and reverse-engineering CLI tools.
        binwalk
        dc3dd
        ddrescue
        exiftool
        foremost
        hexyl
        radare2
        rizin
        sleuthkit
        testdisk
        volatility3

        # Password auditing and wireless assessment.
        aircrack-ng
        cewl
        crunch
        hashcat
        hashcat-utils
        hydra
        john
        ncrack
      ]
    );

  home.sessionVariables = {
    LANG = "en_US.UTF-8";
    LC_CTYPE = "en_US.UTF-8";
    OSFONTDIR = lib.concatStringsSep ":" [
      "${config.home.profileDirectory}/share/fonts/opentype/noto-cjk"
      "${config.home.profileDirectory}/share/fonts/opentype/berkley-mono"
    ];
  };

  home.sessionPath = [
    "${config.home.homeDirectory}/.cargo/bin"
  ];

  home.activation.bootstrapRust = lib.hm.dag.entryAfter [ "writeBoundary" ] ''
    export HOME=${lib.escapeShellArg config.home.homeDirectory}
    export PATH=${lib.escapeShellArg "${config.home.profileDirectory}/bin"}:$PATH
    export RUSTUP_BIN=${lib.escapeShellArg "${pkgs.rustup}/bin/rustup"}
    if ! ${../bin/bootstrap-rust.sh} stable; then
      if [ "''${HM_STRICT_RUST_BOOTSTRAP:-0}" = "1" ]; then
        echo "Rust bootstrap failed with HM_STRICT_RUST_BOOTSTRAP=1." >&2
        exit 1
      fi

      echo "warning: Rust bootstrap failed during Home Manager activation; continuing without a managed default toolchain." >&2
      echo "warning: Re-run bin/bootstrap-rust.sh stable after network access is available, or set HM_STRICT_RUST_BOOTSTRAP=1 to make this fatal again." >&2
    fi
  '';
}
