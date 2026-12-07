{ lib, pkgs, ... }:
let
  # GitHub's 3072-bit RSA host key. Its other host keys are 256-bit
  # curves, which the December 2026 NSA advisory flags. Fingerprint
  # SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s matches
  # api.github.com/meta and GitHub's published fingerprints.
  githubRsaHostKey = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQCj7ndNxQowgcQnjshcLrqPEiiphnt+VTTvDP6mHBL9j1aNUkY4Ue1gvwnGLVlOhGeYrnZaMgRK6+PKCUXaDbC7qtbW8gIkhL7aGCsOr/C56SJMy/BCZfxd1nWzAOxSDPgVsmerOBYfNqltV9/hWCqBywINIR+5dIg6JTJ72pcEpEjcYgXkE2YEFXV1JHnsKgbLWNlhScqb2UmyRkQyytRLtL+38TGxkxCflmO+5Z8CSSNY7GidjMIZ7Q4zMjA2n1nGrlTDkzwDCsw+wqFPGQA179cnfGWOWRVruj16z6XyvxvjJwbz0wQZ75XK5tKSb7FNyeIEs4TT4jk+S4dhPeAUC5y+bDYirYgM4GC7uEnztnZyaVWQ7B381AK4Qdrwt51ZqExKbQpTUNn+EjqoTwvqNj4kqx5QUCI0ThS/YkOxJCXmPUWZbhjpCg56i+2aB6CmK2JGhn57K5mj0MNdBXA4/WnwH6XoPWJzK5Nyu2zB3nAZp+S5hpQs+p1vN1/wsjk=";
in
{
  home.file.".ssh/known_hosts_github".text = "github.com ${githubRsaHostKey}\n";

  programs.ssh = {
    enable = true;
    # The pinned OpenSSH speaks the same ML-DSA algorithm names as jmws;
    # macOS's /usr/bin/ssh (10.5) only knows the pre-standard draft names.
    # This build has no Keychain support, so UseKeychain no longer applies.
    package = pkgs.openssh;
    enableDefaultConfig = false;
    # Rendered before the first Host block. ssh rejects an unknown keyword
    # where it appears, so this must precede github.com's UseKeychain, which
    # stays for Apple tools that still read this file.
    extraOptionOverrides = lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
      IgnoreUnknown = "UseKeychain";
    };
    settings = {
      "*" = {
        KexAlgorithms = "mlkem768x25519-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com";
        ForwardAgent = "no";
        AddKeysToAgent = "no";
        Compression = "no";
        ServerAliveInterval = 0;
        ServerAliveCountMax = 3;
        HashKnownHosts = "no";
        UserKnownHostsFile = "~/.ssh/known_hosts";
        ControlMaster = "no";
        ControlPath = "~/.ssh/master-%r@%n:%p";
        ControlPersist = "no";
      };

      "github.com" = {
        AddKeysToAgent = "yes";
        ControlMaster = "auto";
        ControlPath = "~/.ssh/cm-%C";
        ControlPersist = "10m";
        IdentitiesOnly = "yes";
        # Each machine has its own private key. ssh skips a listed file
        # that is missing, so a machine without the P-384 key yet keeps
        # using Ed25519. Remove Ed25519 once every machine has migrated.
        IdentityFile = [
          "~/.ssh/id_ecdsa384"
          "~/.ssh/id_ed25519"
        ];
        HostKeyAlgorithms = "rsa-sha2-512,rsa-sha2-256";
        UserKnownHostsFile = "~/.ssh/known_hosts_github";
        StrictHostKeyChecking = "yes";
      }
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        UseKeychain = "yes";
      };

      "jmws" = {
        ControlMaster = "auto";
        ControlPath = "~/.ssh/cm-%C";
        ControlPersist = "10m";
        # The hybrid post-quantum key goes first; ssh skips a missing file,
        # so Ed25519 keeps working until the new key is authorized on jmws.
        IdentitiesOnly = "yes";
        IdentityFile = [
          "~/.ssh/id_mldsa44_ed25519"
          "~/.ssh/id_ed25519"
        ];
      };
    };
  };
}
