{ lib, pkgs, ... }:
let
  # GitHub's 3072-bit RSA host key. Its other host keys are 256-bit
  # curves, which the December 2026 NSA advisory flags. Fingerprint
  # SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s matches
  # api.github.com/meta and GitHub's published fingerprints.
  githubRsaHostKey = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQCj7ndNxQowgcQnjshcLrqPEiiphnt+VTTvDP6mHBL9j1aNUkY4Ue1gvwnGLVlOhGeYrnZaMgRK6+PKCUXaDbC7qtbW8gIkhL7aGCsOr/C56SJMy/BCZfxd1nWzAOxSDPgVsmerOBYfNqltV9/hWCqBywINIR+5dIg6JTJ72pcEpEjcYgXkE2YEFXV1JHnsKgbLWNlhScqb2UmyRkQyytRLtL+38TGxkxCflmO+5Z8CSSNY7GidjMIZ7Q4zMjA2n1nGrlTDkzwDCsw+wqFPGQA179cnfGWOWRVruj16z6XyvxvjJwbz0wQZ75XK5tKSb7FNyeIEs4TT4jk+S4dhPeAUC5y+bDYirYgM4GC7uEnztnZyaVWQ7B381AK4Qdrwt51ZqExKbQpTUNn+EjqoTwvqNj4kqx5QUCI0ThS/YkOxJCXmPUWZbhjpCg56i+2aB6CmK2JGhn57K5mj0MNdBXA4/WnwH6XoPWJzK5Nyu2zB3nAZp+S5hpQs+p1vN1/wsjk=";
  # jmws's hybrid ML-DSA-44 + Ed25519 host key, read from
  # /etc/ssh/ssh_host_mldsa44_ed25519_key.pub over a session pinned to its
  # Ed25519 host key. Fingerprint
  # SHA256:6KWruKJM+u+xb7AKCH1wu8Ga2bYkjvoy7UstTrqiaiU.
  jmwsMldsaHostKey = "ssh-mldsa44-ed25519 AAAAE3NzaC1tbGRzYTQ0LWVkMjU1MTkAAAVAH96H23s1dfK4HdrbVT5GCBJu9YQ3YWvQr3BOyPStN48rvnwuj69jOBrpZgTEJKEaJ85HtswGhiIqlYvq5XcWpok/0PIE8CC8X8OcsRt04Ds/wYEaMsL9F/bNGo3cb1nrH5GHYO/G5z1uCjm8QPWjWt2gHo9TX/5eb72NzQ1SAYcrJ1SDowouQN2fwB8PI6m8p+gXgrhH+SoQsjZqgbfsmsbmfBf2IPzaz3WEP+1EUVRR+14yVX1i9+gTKI0HCNXUOUAwFRL5JoDThnaqc7GXwl+M8clli+enFxfC/THxuBVCav53cYr2iWxNcJDiBCZbFdPRIOAyFxXslvBKYRG65+/NXvNIjmmLmrNjD26zQDxFmtwgm5Rw3UoFMmsDiQTZAZ5yqhUU8QWXxVV3aAz4hFVJuEc2JKRO92gOQaYsY411EQW6oHvqvOrR+cIvqsnBu83oRb0j/Y9mh2MeXMCtF+Pjq2rPqMGTeM7AUWxlJIhpsWdL/5kQwZVPPO4hV0msX5sTlZtPd3g3GE+5Jhg9R23rPcPpxA8j0AL21idG2/obltTUb2bvY9LgA3qWX0VidmenhMk62xLv0ThrL3rdfh2waivc7iqjoUKtluYOZirZy9Ucqnkn/St19l0qa6m1OQijCpcRmF/Z2W/ybm19gK6s3vaxg7NWoibpRC20BxY1rOtQSrHR8s9NoNl7RnIxaKROEgDddvYGwLtLNkHmSfBkg9m9cQseLtXk8UmmPtmg0XjyXbHV62rQLez5Zg9B0eixzm/+WoYXDtLayZkwy9Akcb4igcXmaY/bCEb0UdludiW1Zi7XYBvqgjnTqopD+XwQvYUThSCXxyvs5/9M3+IcTyfzqUkw6C8NYREIynytAtay7p1sKGAuMDynBOty9TalfVm1yP5cLCiQjUSRWb2fCgjM6ENl5Am5kGn9NHFjCBhRbHpegTEbOkl5HH/LD7R2Vl+fSyzS/+uLFDE0cDttEUiQH0rhmHxeqOYAsWq/HHnnueVPHv3ktzVE3GcX4YVTHNH18Dz4IeYnihE5HnD1xUi8NADTL1QHzCZEGbkePXa2gfCfEzyziRWFRRhc5NJN7XvBSsmNPfT5C/mGSul9OhRdQ9TrGmqVDM1eazyr0AlMt5zvS4X5dRnpZD2ehirz3ifaTe5KuH5U5tbkxtn0Jn0Vh4haKrrvtoA+pep2+ULdka7+RYeC9jS4EIuyq++T6X4bTJlW+z9i+MyGXTnZDZaaEqYjHc7hVyQi7cYHtWIol4hpAdWpUgEvfY2FKZyUhXfzbnSRBhCtGzc2m8Pw0IdvCEy2vXrB6Bzaacv/nTrkM+pGBV6KoTP7MQ8tHTlLB65bIZBYOmzWykvA7Mo4pl98PQclApjo1qpqGwsMEVG89jZp3fEGCVwwh6DRIS/v/K1tmgYk/0wd5nUZd9FxsRzcNEX//DjA9i/f8FrWeoMicmCEyfoGA829ZBjxsRjyviWSkL1XDvjyuREhzuDgs3CfwLPipyZyGmBdmfy0QTvtdxQkmU1L65btAYu0jdHK6i1wDcrfsDx91cA8FEbmytyUHPi0KpbkT0IEez9Ks5gRq/6io72FV5c+vW+33fHgPoVEwT5iV9dGp5HnukTiLvaFiohcoQzoPUoN74ajH6IJQa4gjof2oOtUPCM6Ujm4stleWAv4Ad2C+WYBrDtWRYwPSwiuj2m2Czeirn+aOb2QBOoxVLSFV9C3y9gSbl0whsrJfZX+NB5P79HR9rzCvqnAuZ+jyjnjPOH2X4DACQwNgiEJMQjI56wlv8L3";
in
{
  home.file.".ssh/known_hosts_github".text = "github.com ${githubRsaHostKey}\n";
  home.file.".ssh/known_hosts_jmws".text = "jmws ${jmwsMldsaHostKey}\n";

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
        # Post-quantum on both sides: only the hybrid ML-DSA key logs in,
        # and the strict known_hosts file holds only jmws's hybrid ML-DSA
        # host key, so any other host key is refused. No HostKeyAlgorithms:
        # macOS's /usr/bin/ssh rejects the whole file over that value.
        IdentitiesOnly = "yes";
        IdentityFile = "~/.ssh/id_mldsa44_ed25519";
        UserKnownHostsFile = "~/.ssh/known_hosts_jmws";
        StrictHostKeyChecking = "yes";
      };
    };
  };
}
