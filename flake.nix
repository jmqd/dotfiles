{
  description = "dotfiles tooling";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    notion-cli = {
      url = "github:lox/notion-cli/v0.7.0";
      flake = false;
    };
    # Pinned to a release: this package handles decrypted secrets in every
    # Emacs session, so `nix flake update` must not move it unreviewed.
    emacs-sops = {
      url = "github:djgoku/sops/v0.2.1";
      flake = false;
    };
    # Source of turso_merge_pr (pkgs/turso-merge-pr). Tracks main.
    turso = {
      url = "github:tursodatabase/turso";
      flake = false;
    };
    # Source only: upstream's flake builds with its own rust-toolchain.toml
    # (default profile plus rust-analyzer, llvm-tools and four cross targets)
    # and imports a second Nixpkgs, so mkLocalPackages builds it instead.
    trueflow = {
      url = "github:trueflow-dev/trueflow";
      flake = false;
    };
    voxtype = {
      url = "github:peteonrails/voxtype/v2.0.0";
      inputs.flake-utils.follows = "flake-utils";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The prebuilt Rex server for Linux. flake.lock records the URL of one
    # release. macOS uses the app in pkgs/rex, which bundles its own server.
    rex = {
      url = "https://pkgs.superlogical.com/rex/nix/stable.tar.gz";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      flake-utils,
      rust-overlay,
      notion-cli,
      trueflow,
      turso,
      voxtype,
      emacs-sops,
      home-manager,
      rex,
      ...
    }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];

      # One package set per system and config. Reuse nixpkgs.legacyPackages for
      # the plain set so flake.nix shares the same instance as home-manager and
      # voxtype instead of evaluating another copy of nixpkgs per system.
      pkgsBySystem = nixpkgs.lib.genAttrs systems (system: nixpkgs.legacyPackages.${system});
      unfreePkgsBySystem = nixpkgs.lib.genAttrs systems (
        system:
        import nixpkgs {
          inherit system;
          config.allowUnfree = true;
        }
      );

      macosAllowUnfree = [
        "antigravity-cli"
        "berkley-mono"
        "claude-code"
        "codex-desktop"
        "discord"
        "gemini"
        "hex-cli"
        "orbstack"
        "raycast"
        "rex"
        "spotify"
        "whatsapp-for-mac"
        "wispr-flow"
      ];
      macosPkgsBySystem = nixpkgs.lib.genAttrs [ "aarch64-darwin" ] (
        system:
        import nixpkgs {
          inherit system;
          config.allowUnfreePredicate = pkg: builtins.elem (nixpkgs.lib.getName pkg) macosAllowUnfree;
        }
      );

      # Local crates build with the newest stable Rust in the locked rust-overlay
      # rather than whichever rustc the Nixpkgs revision happens to ship.
      # mkRustBin reuses the caller's package set; applying the overlay would
      # evaluate another copy of nixpkgs per system.
      mkRustPlatform =
        pkgs:
        let
          toolchain = (rust-overlay.lib.mkRustBin { } pkgs).stable.latest.minimal;
        in
        pkgs.makeRustPlatform {
          cargo = toolchain;
          rustc = toolchain;
        };

      rustPlatformBySystem = nixpkgs.lib.genAttrs systems (system: mkRustPlatform pkgsBySystem.${system});

      mkLocalPackages =
        {
          pkgs,
          unfreePkgs ? pkgs,
          rustPlatform ? mkRustPlatform pkgs,
        }:
        let
          system = pkgs.stdenv.hostPlatform.system;
          mkPinnedApp = name: unfreePkgs.callPackage (./pkgs + "/${name}") { };
        in
        {
          notion-cli = pkgs.buildGoModule rec {
            pname = "notion-cli";
            version = "0.7.0";
            src = notion-cli;
            vendorHash = "sha256-nvdNSQ2wr3adSEon7EAYpDwOx2vyybq+t9qaZIDV2g4=";

            ldflags = [
              "-X main.version=v${version}"
            ];

            meta = with pkgs.lib; {
              description = "Notion CLI";
              homepage = "https://github.com/lox/notion-cli";
              license = licenses.mit;
              mainProgram = "notion-cli";
              platforms = platforms.unix;
            };
          };

          trueflow =
            let
              src = "${trueflow}/trueflow";
            in
            rustPlatform.buildRustPackage {
              pname = "trueflow";
              inherit ((pkgs.lib.importTOML "${src}/Cargo.toml").package) version;
              inherit src;
              cargoLock.lockFile = "${src}/Cargo.lock";
              nativeBuildInputs = [ pkgs.pkg-config ];
              # Upstream's package outputs skip tests as well; its cargo
              # workflow runs them.
              doCheck = false;
            };

          omp = pkgs.callPackage ./pkgs/omp { };

          turso-merge-pr = pkgs.callPackage ./pkgs/turso-merge-pr { inherit turso; };

          oracle = pkgs.callPackage ./pkgs/oracle { };

          # Manually pinned Antigravity CLI (nixpkgs lags behind upstream releases).
          antigravity-cli = unfreePkgs.callPackage ./pkgs/antigravity-cli { };

          # Manually pinned claude-code (nixpkgs lags behind upstream releases).
          claude-code = unfreePkgs.callPackage ./pkgs/claude-code { };

          # Manually pinned Gemini CLI (nixpkgs lags behind upstream releases).
          gemini-cli = pkgs.callPackage ./pkgs/gemini-cli { };

          codex-desktop = unfreePkgs.callPackage ./pkgs/codex-desktop { };

          rex = unfreePkgs.callPackage ./pkgs/rex { };

          wispr-flow = unfreePkgs.callPackage ./pkgs/wispr-flow { };

          # Manually pinned Hex CLI; nixpkgs does not package it.
          hex-cli = unfreePkgs.callPackage ./pkgs/hex-cli { };

          # Darwin apps whose pins in pins/ override nixpkgs; packaged so
          # `flow pin bump` can build them. xcodes is MIT-licensed and uses the
          # free package set.
          gemini = mkPinnedApp "gemini";
          spotify = mkPinnedApp "spotify";
          whatsapp = mkPinnedApp "whatsapp";
          xcodes = pkgs.callPackage ./pkgs/xcodes { };

          flow = pkgs.callPackage ./pkgs/flow {
            inherit rustPlatform;
            zoekt = pkgs.callPackage ./pkgs/zoekt { };
          };

          agent-feedback = pkgs.callPackage ./projects/agent-feedback { inherit rustPlatform; };

          houserules = pkgs.callPackage ./projects/houserules { inherit rustPlatform; };

          omp-phone = pkgs.callPackage ./projects/omp-phone { inherit rustPlatform; };

          slack-cache = pkgs.callPackage ./projects/slack-cache { inherit rustPlatform; };

          spotify-export = pkgs.callPackage ./projects/spotify-export { inherit rustPlatform; };

          switchboard = pkgs.callPackage ./projects/switchboard { inherit rustPlatform; };

          voxtype =
            let
              upstream = voxtype.packages.${system};
              # Upstream's lock keeps releases with open advisories (most
              # recently serde_json, RUSTSEC-2026-0649/0650/0659, url,
              # RUSTSEC-2026-0592, and zbus 5 with zvariant 5,
              # RUSTSEC-2026-0724/0740/0741). pkgs/voxtype/Cargo.lock is
              # upstream's lock after
              #   cargo update -p serde_json
              #   cargo update -p url --precise <latest>
              #   cargo update -p zbus@<locked 5.x>
              # (a plain `-p url` leaves it in place). Regenerate it on each
              # voxtype bump; drop it once upstream catches up.
              lockFile = ./pkgs/voxtype/Cargo.lock;
              unwrapped = upstream.voxtype-unwrapped.overrideAttrs (old: {
                cargoDeps = pkgs.rustPlatform.importCargoLock {
                  inherit lockFile;
                  outputHashes = {
                    "openvino-finder-0.11.0" = "sha256-nQWeHNdLlRk+owh3B6VpArAG2dr66HeBI2RHfDhyvvU=";
                    "openvino-genai-0.11.0" = "sha256-nQWeHNdLlRk+owh3B6VpArAG2dr66HeBI2RHfDhyvvU=";
                    "openvino-genai-sys-0.11.0" = "sha256-nQWeHNdLlRk+owh3B6VpArAG2dr66HeBI2RHfDhyvvU=";
                    "openvino-sys-0.11.0" = "sha256-nQWeHNdLlRk+owh3B6VpArAG2dr66HeBI2RHfDhyvvU=";
                    "voxasr-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-arm-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-core-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-hexagon-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-metal-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-vk-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                    "voxasr-x86-0.1.0" = "sha256-vLlq3ZHw8Zrt3Rg9T89B5jF6jUz9gslUPp6IxrLYGvQ=";
                  };
                };
                # Racy upstream tests: they re-bind local ports that parallel
                # tests' forked children can still hold, so they fail with
                # PortsBusy now and then (see free_port upstream).
                checkFlags = (old.checkFlags or [ ]) ++ [
                  "--skip=meeting::actions::oauth::tests::"
                ];
                postPatch = (old.postPatch or "") + ''
                  cp ${lockFile} Cargo.lock
                '';
              });
            in
            upstream.default.overrideAttrs { paths = [ unwrapped ]; }
            // {
              inherit (unwrapped) version;
            };
        };

      localPkgsBySystem = nixpkgs.lib.genAttrs systems (
        system:
        mkLocalPackages {
          pkgs = pkgsBySystem.${system};
          unfreePkgs = unfreePkgsBySystem.${system};
          rustPlatform = rustPlatformBySystem.${system};
        }
      );

      macosLocalPkgsBySystem = nixpkgs.lib.genAttrs [ "aarch64-darwin" ] (
        system: mkLocalPackages { pkgs = macosPkgsBySystem.${system}; }
      );

      unfreeLocalPkgsBySystem = nixpkgs.lib.genAttrs systems (
        system: mkLocalPackages { pkgs = unfreePkgsBySystem.${system}; }
      );

      mkHomePackagesModule =
        {
          localPkgs ? null,
        }:
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          local = if localPkgs != null then localPkgs else mkLocalPackages { inherit pkgs; };
        in
        {
          options.jmq.packageSets.customCli.enable = lib.mkOption {
            type = lib.types.bool;
            default = true;
            description = ''
              Install locally packaged CLI/AI tools from this flake. Disable on
              slower machines to keep Home Manager switches on mostly cached
              nixpkgs packages.
            '';
          };

          config = lib.mkMerge [
            # Host modules such as home/hosts/work-macos.nix add their own
            # local packages.
            { _module.args.localPkgs = local; }
            # A prebuilt download, so lite homes that skip customCli keep it.
            { home.packages = [ local.antigravity-cli ]; }
            (lib.mkIf config.jmq.packageSets.customCli.enable {
              home.packages = [
                local.claude-code
                local.flow
                local.gemini-cli
                local.houserules
                pkgs.gws
                local.notion-cli
                local.oracle
                local.omp
                local.slack-cache
                local.trueflow
              ]
              ++ lib.optionals pkgs.stdenv.hostPlatform.isDarwin [ local.codex-desktop ];
              programs.agent-feedback.package = local.agent-feedback;
              services.omp-phone.package = local.omp-phone;
              services.switchboard.package = local.switchboard;
              programs.voxtype = lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
                enable = true;
                package = local.voxtype;
                model.name = "base.en";
                service.enable = true;
                settings.hotkey.enabled = true;
              };
              # Linux hosts with a BMC log as root instead (nixos/hosts/jmws-thermal.nix).
              # Apple Silicon dies run near 100 °C under sustained load, so
              # alert only past that.
              launchd.agents.flow-thermal = lib.mkIf pkgs.stdenv.hostPlatform.isDarwin {
                enable = true;
                config = {
                  ProgramArguments = [
                    "${local.flow}/bin/flow"
                    "--automated"
                    "thermal"
                    "sample"
                    "--notify"
                    "--alert-at"
                    "105"
                  ];
                  StartInterval = 60;
                  RunAtLoad = true;
                  ProcessType = "Background";
                  StandardOutPath = "/dev/null";
                  StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/flow-thermal.err.log";
                };
              };
            })
          ];
        };

      nixFiles = map (path: nixpkgs.lib.removePrefix "${toString ./.}/" (toString path)) (
        builtins.filter (path: nixpkgs.lib.hasSuffix ".nix" (toString path)) (
          nixpkgs.lib.filesystem.listFilesRecursive ./.
        )
      );

      perSystem = flake-utils.lib.eachSystem systems (
        system:
        let
          pkgs = pkgsBySystem.${system};
          local = localPkgsBySystem.${system};
          notionCliPkg = local.notion-cli;
          trueflowPkg = local.trueflow;
          piPkg = local.omp;
          oraclePkg = local.oracle;
          antigravityCliPkg = local.antigravity-cli;
          claudeCodePkg = local.claude-code;
          geminiCliPkg = local.gemini-cli;
          codexDesktopPkg = local.codex-desktop;
          wisprFlowPkg = local.wispr-flow;
          flowPkg = local.flow;
          voxtypePkg = local.voxtype;

          shellScriptFiles = [
            ".githooks/pre-push"
            "bin/audit-deps.sh"
            "bin/bootstrap-macos.sh"
            "bin/bootstrap-rust.sh"
            "bin/clean-stale.sh"
            "bin/cpu-throttle.sh"
            "bin/emacs-handcrafted"
            "bin/emacs-handcrafted-client"
            "bin/emacs-handcrafted-daemon"
            "bin/fan-mode.sh"
            "bin/git-clean-stale.sh"
            "bin/hm-switch.sh"
            "bin/linear"
            "bin/link-private-data.sh"
            "bin/lint-secrets.sh"
            "bin/omp-fan-out.sh"
            "bin/pr-triage.sh"
            "bin/remove-nix-cache.sh"
            "bin/setup-git-hooks.sh"
            "bin/setup-homelab-ca.sh"
            "bin/vrm-check.sh"
            "tests/bootstrap-rust-mapfile.sh"
            "tests/clean-stale.sh"
            "tests/flow-search-smoke.sh"
            "tests/git-clean-stale.sh"
            "tests/hm-switch-failure.sh"
            "tests/omp-magic-words.sh"
            "tests/pre-push-secrets.sh"
            "tests/run.sh"
            "tests/stylometry-skill.sh"
          ];

          checkSource =
            files:
            pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions (map (file: ./. + "/${file}") files);
            };
          shellCheckSource = checkSource shellScriptFiles;

          nixfmtCheck =
            pkgs.runCommand "nixfmt-check"
              {
                nativeBuildInputs = [ pkgs.nixfmt ];
              }
              ''
                cd ${checkSource nixFiles}
                nixfmt --check ${pkgs.lib.escapeShellArgs nixFiles}
                touch $out
              '';

          repoFormatter = pkgs.writeShellApplication {
            name = "dotfiles-fmt";
            runtimeInputs = [
              pkgs.findutils
              pkgs.git
              pkgs.nixfmt
            ];
            text = ''
              has_path_arg=0
              after_double_dash=0
              for arg in "$@"; do
                if [ "$after_double_dash" -eq 1 ]; then
                  has_path_arg=1
                  break
                fi
                case "$arg" in
                --)
                  after_double_dash=1
                  ;;
                -*) ;;
                *)
                  has_path_arg=1
                  break
                  ;;
                esac
              done

              if [ "$has_path_arg" -eq 1 ]; then
                exec nixfmt "$@"
              fi

              if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
                mapfile -d "" -t files < <(git ls-files -z -- '*.nix')
              else
                mapfile -d "" -t files < <(
                  find . -name '*.nix' \
                    -not -path './.git/*' \
                    -not -path './.direnv/*' \
                    -not -path './result*' \
                    -print0
                )
              fi

              if [ "''${#files[@]}" -eq 0 ]; then
                exit 0
              fi

              exec nixfmt "$@" "''${files[@]}"
            '';
          };

          shellcheckCheck =
            pkgs.runCommand "shellcheck-bin-scripts"
              {
                nativeBuildInputs = [ pkgs.shellcheck ];
              }
              ''
                cd ${shellCheckSource}
                shellcheck ${pkgs.lib.escapeShellArgs shellScriptFiles}
                touch $out
              '';

          shfmtCheck =
            pkgs.runCommand "shfmt-bin-scripts"
              {
                nativeBuildInputs = [ pkgs.shfmt ];
              }
              ''
                cd ${shellCheckSource}
                shfmt -d ${pkgs.lib.escapeShellArgs shellScriptFiles}
                touch $out
              '';

          magicWordsTests =
            pkgs.runCommand "magic-words-tests"
              {
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                cd ${
                  checkSource [
                    "home/.omp/MAGIC_WORDS.md"
                    "home/.pi/agent/extensions/magic-words/core.ts"
                    "home/.pi/agent/extensions/magic-words/core.test.ts"
                  ]
                }
                node --test home/.pi/agent/extensions/magic-words/core.test.ts
                touch $out
              '';

          reviewOrchestratorTests =
            pkgs.runCommand "review-orchestrator-tests"
              {
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                cd ${
                  checkSource [
                    "home/.pi/agent/extensions/review-orchestrator/core.ts"
                    "home/.pi/agent/extensions/review-orchestrator/core.test.ts"
                  ]
                }
                node --test home/.pi/agent/extensions/review-orchestrator/core.test.ts
                touch $out
              '';

          ompPhoneExtensionTests =
            pkgs.runCommand "omp-phone-extension-tests"
              {
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                cd ${
                  checkSource [
                    "projects/omp-phone/package.json"
                    "projects/omp-phone/extension/index.ts"
                    "projects/omp-phone/extension/index.test.ts"
                  ]
                }
                node --test projects/omp-phone/extension/index.test.ts
                touch $out
              '';

          switchboardExtensionTests =
            pkgs.runCommand "switchboard-extension-tests"
              {
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                cd ${
                  checkSource [
                    "projects/switchboard/package.json"
                    "projects/switchboard/extension/index.ts"
                    "projects/switchboard/extension/index.test.ts"
                  ]
                }
                node --test projects/switchboard/extension/index.test.ts
                touch $out
              '';

          switchboardWebTests =
            pkgs.runCommand "switchboard-web-tests"
              {
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                cd ${
                  checkSource [
                    "projects/switchboard/package.json"
                    "projects/switchboard/web/markdown.js"
                    "projects/switchboard/web/review.js"
                    "projects/switchboard/web/leverage.js"
                    "projects/switchboard/web/entities.js"
                    "projects/switchboard/web/finder.js"
                    "projects/switchboard/web/graph.js"
                    "projects/switchboard/web/diagram.js"
                    "projects/switchboard/web/project-map.js"
                    "projects/switchboard/web/textbox.js"
                    "projects/switchboard/web/keys.js"
                    "projects/switchboard/web/app.js"
                    "projects/switchboard/tests/markdown.test.ts"
                    "projects/switchboard/tests/review.test.ts"
                    "projects/switchboard/tests/leverage.test.ts"
                    "projects/switchboard/tests/entities.test.ts"
                    "projects/switchboard/tests/finder.test.ts"
                    "projects/switchboard/tests/graph.test.ts"
                    "projects/switchboard/tests/diagram.test.ts"
                    "projects/switchboard/tests/project-map.test.ts"
                    "projects/switchboard/tests/textbox.test.ts"
                    "projects/switchboard/tests/keys.test.ts"
                    "projects/switchboard/tests/app.test.ts"
                  ]
                }
                node --test projects/switchboard/tests/markdown.test.ts \
                  projects/switchboard/tests/review.test.ts \
                  projects/switchboard/tests/leverage.test.ts \
                  projects/switchboard/tests/entities.test.ts \
                  projects/switchboard/tests/finder.test.ts \
                  projects/switchboard/tests/graph.test.ts \
                  projects/switchboard/tests/diagram.test.ts \
                  projects/switchboard/tests/project-map.test.ts \
                  projects/switchboard/tests/textbox.test.ts \
                  projects/switchboard/tests/keys.test.ts \
                  projects/switchboard/tests/app.test.ts
                touch $out
              '';

          bootstrapRustTests =
            pkgs.runCommand "bootstrap-rust-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.coreutils
                ];
              }
              ''
                cd ${
                  checkSource [
                    "bin/bootstrap-rust.sh"
                    "tests/bootstrap-rust-mapfile.sh"
                  ]
                }
                bash tests/bootstrap-rust-mapfile.sh
                touch $out
              '';

          cleanStaleTests =
            pkgs.runCommand "clean-stale-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.coreutils
                  pkgs.findutils
                  pkgs.gawk
                  pkgs.git
                  pkgs.gnugrep
                  pkgs.gnused
                  pkgs.lsof
                  pkgs.ps
                ];
              }
              ''
                cd ${
                  checkSource [
                    "bin/clean-stale.sh"
                    "tests/clean-stale.sh"
                  ]
                }
                bash tests/clean-stale.sh
                touch $out
              '';

          flowSmokeTests =
            pkgs.runCommand "flow-smoke-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.git
                  pkgs.jq
                  flowPkg
                ];
              }
              ''
                cd ${checkSource [ "tests/flow-search-smoke.sh" ]}
                bash tests/flow-search-smoke.sh
                touch $out
              '';

          gitCleanStaleTests =
            pkgs.runCommand "git-clean-stale-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.coreutils
                  pkgs.findutils
                  pkgs.gawk
                  pkgs.git
                  pkgs.gnugrep
                ];
              }
              ''
                cd ${
                  checkSource [
                    "bin/git-clean-stale.sh"
                    "tests/git-clean-stale.sh"
                  ]
                }
                bash tests/git-clean-stale.sh
                touch $out
              '';

          hmSwitchTests =
            pkgs.runCommand "hm-switch-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.coreutils
                  pkgs.gnugrep
                ];
              }
              ''
                cd ${
                  checkSource [
                    "bin/hm-switch.sh"
                    "tests/hm-switch-failure.sh"
                  ]
                }
                bash tests/hm-switch-failure.sh
                touch $out
              '';

          prePushSecretsTests =
            pkgs.runCommand "pre-push-secrets-tests"
              {
                nativeBuildInputs = [
                  pkgs.bash
                  pkgs.coreutils
                  pkgs.git
                  pkgs.gitleaks
                  pkgs.shellcheck
                ];
              }
              ''
                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                # The Linux sandbox has no /usr/bin/env; the hook executes
                # bin/lint-secrets.sh directly, so its shebang must resolve.
                cp -r --no-preserve=mode ${
                  checkSource [
                    ".githooks/pre-push"
                    "bin/lint-secrets.sh"
                    "tests/pre-push-secrets.sh"
                  ]
                } src
                chmod +x src/bin/lint-secrets.sh
                patchShebangs src
                cd src
                bash tests/pre-push-secrets.sh
                touch $out
              '';

          secretsLint = pkgs.writeShellApplication {
            name = "secrets-lint";
            runtimeInputs = [ pkgs.gitleaks ];
            text = ''
              set -euo pipefail
              exec gitleaks dir --config .gitleaks.toml --redact --exit-code 1 --no-banner .
            '';
          };

          secretsLintCheck =
            pkgs.runCommand "secrets-lint-check"
              {
                nativeBuildInputs = [ secretsLint ];
              }
              ''
                cd ${./.}
                secrets-lint
                touch $out
              '';
        in
        {
          formatter = repoFormatter;

          devShells = {
            default = pkgs.mkShellNoCC {
              packages =
                (with pkgs; [
                  awscli2
                  # bin/clean-stale.sh needs bash 4+; macOS's /bin/bash is 3.2.
                  bash
                  curl
                  git
                  gitleaks
                  gogcli
                  gws
                  just
                  jq
                  nixfmt
                  python3
                  shellcheck
                  shfmt
                ])
                ++ [
                  piPkg
                  trueflowPkg
                ];
              # The pre-push secret scan only protects a checkout whose
              # core.hooksPath points at .githooks, and a fresh clone's does
              # not. Entering the dev shell at the repo root (direnv does
              # this) turns it on.
              shellHook = ''
                if [ -f .githooks/pre-push ] && [ -f bin/setup-git-hooks.sh ] &&
                  [ "$(git config --get core.hooksPath 2>/dev/null)" != .githooks ]; then
                  git config core.hooksPath .githooks 2>/dev/null || true
                fi
              '';
            };

          };

          packages = {
            agent-feedback = local.agent-feedback;
            antigravity-cli = antigravityCliPkg;
            claude-code = claudeCodePkg;
            flow = flowPkg;
            gemini-cli = geminiCliPkg;
            gogcli = pkgs.gogcli;
            googleworkspace-cli = pkgs.gws;
            home-manager = home-manager.packages.${system}.home-manager;
            houserules = local.houserules;
            notion-cli = notionCliPkg;
            omp = piPkg;
            omp-phone = local.omp-phone;
            oracle = oraclePkg;
            pi = piPkg;
            secrets-lint = secretsLint;
            slack-cache = local.slack-cache;
            spotify-export = local.spotify-export;
            switchboard = local.switchboard;
            switchboard-desktop = local.switchboard.desktop;
            turso-merge-pr = local.turso-merge-pr;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            voxtype = voxtypePkg;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
            codex-desktop = codexDesktopPkg;
            gemini = local.gemini;
            hex-cli = local.hex-cli;
            rex = local.rex;
            spotify = local.spotify;
            whatsapp = local.whatsapp;
            wispr-flow = wisprFlowPkg;
            xcodes = local.xcodes;
          };

          checks = {
            agent-feedback = local.agent-feedback;
            antigravity-cli = antigravityCliPkg;
            bootstrap-rust-tests = bootstrapRustTests;
            claude-code = claudeCodePkg;
            clean-stale-tests = cleanStaleTests;
            flow-smoke-tests = flowSmokeTests;
            gemini-cli = geminiCliPkg;
            googleworkspace-cli = pkgs.gws;
            git-clean-stale-tests = gitCleanStaleTests;
            hm-switch-tests = hmSwitchTests;
            houserules = local.houserules;
            magic-words-tests = magicWordsTests;
            nixfmt = nixfmtCheck;
            notion-cli = notionCliPkg;
            omp = piPkg;
            omp-phone-extension-tests = ompPhoneExtensionTests;
            oracle = oraclePkg;
            pre-push-secrets-tests = prePushSecretsTests;
            review-orchestrator-tests = reviewOrchestratorTests;
            secrets-lint = secretsLintCheck;
            shellcheck-bin-scripts = shellcheckCheck;
            shfmt-bin-scripts = shfmtCheck;
            slack-cache = local.slack-cache;
            switchboard = local.switchboard;
            switchboard-crate-tests = local.switchboard.tests.crate;
            switchboard-desktop = local.switchboard.desktop;
            switchboard-extension-tests = switchboardExtensionTests;
            switchboard-web-tests = switchboardWebTests;
            turso-merge-pr = local.turso-merge-pr;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            voxtype = voxtypePkg;
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
            codex-desktop = codexDesktopPkg;
            rex = local.rex;
            wispr-flow = wisprFlowPkg;
          };

          apps = {
            claude-code = {
              type = "app";
              program = "${claudeCodePkg}/bin/claude";
              meta.description = "Run Claude Code";
            };
            flow = {
              type = "app";
              program = "${flowPkg}/bin/flow";
              meta.description = "Run Flow";
            };
            home-manager = {
              type = "app";
              program = "${home-manager.packages.${system}.home-manager}/bin/home-manager";
              meta.description = "Run Home Manager";
            };
            omp = {
              type = "app";
              program = "${piPkg}/bin/omp";
              meta.description = "Run OMP";
            };
            oracle = {
              type = "app";
              program = "${oraclePkg}/bin/oracle";
              meta.description = "Run Oracle";
            };
            oracle-mcp = {
              type = "app";
              program = "${oraclePkg}/bin/oracle-mcp";
              meta.description = "Run the Oracle MCP server";
            };
            pi = {
              type = "app";
              program = "${piPkg}/bin/pi";
              meta.description = "Run the Pi compatibility alias";
            };
            secrets-lint = {
              type = "app";
              program = "${secretsLint}/bin/secrets-lint";
              meta.description = "Scan the repository for secrets";
            };
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            voxtype = {
              type = "app";
              program = "${voxtypePkg}/bin/voxtype";
              meta.description = "Run Voxtype";
            };
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
            codex-desktop = {
              type = "app";
              program = "${codexDesktopPkg}/Applications/Codex.app/Contents/MacOS/ChatGPT";
              meta.description = "Run Codex desktop";
            };
          };
        }
      );

      mkHome =
        {
          module,
          extraModules ? [ ],
          pkgs,
          localPkgs ? null,
        }:
        home-manager.lib.homeManagerConfiguration {
          inherit pkgs;
          extraSpecialArgs = {
            inherit emacs-sops;
          };
          modules = [
            module
            (mkHomePackagesModule { inherit localPkgs; })
            voxtype.homeManagerModules.default
            rex.homeManagerModules.default
          ]
          ++ extraModules;
        };

      mkMacosHome =
        {
          system,
          extraModules ? [ ],
          impureUser ? false,
        }:
        let
          bootstrapModules = nixpkgs.lib.optionals impureUser [
            (
              let
                bootstrapUser =
                  let
                    explicitUser = builtins.getEnv "HM_BOOTSTRAP_USER";
                    envUser = builtins.getEnv "USER";
                  in
                  if explicitUser != "" then
                    explicitUser
                  else if envUser != "" then
                    envUser
                  else
                    "jmq";
                bootstrapHome =
                  let
                    envHome = builtins.getEnv "HOME";
                  in
                  if envHome != "" then envHome else "/Users/${bootstrapUser}";
              in
              {
                home.username = nixpkgs.lib.mkForce bootstrapUser;
                home.homeDirectory = nixpkgs.lib.mkForce bootstrapHome;
              }
            )
          ];
        in
        mkHome {
          module = ./home/hosts/jmq-macos.nix;
          pkgs = macosPkgsBySystem.${system};
          localPkgs = macosLocalPkgsBySystem.${system};
          extraModules = bootstrapModules ++ extraModules;
        };

      liteHomeModule =
        { lib, ... }:
        {
          jmq.packageSets.customCli.enable = false;
          jmq.linux.desktop.enable = false;
          jmq.linux.heavyweightApps.enable = false;
          jmq.yubikey.otp.longPressOnly.enforceOnActivation = lib.mkForce false;
        };

      mkNixosHost =
        {
          system,
          hostModule,
          homeModule,
        }:
        nixpkgs.lib.nixosSystem {
          inherit system;
          modules = [
            hostModule
            home-manager.nixosModules.home-manager
            (
              { pkgs, ... }:
              let
                localPkgs = mkLocalPackages { inherit pkgs; };
              in
              {
                _module.args.flowPkg = localPkgs.flow;
                home-manager.backupFileExtension = "hm-backup";
                home-manager.useGlobalPkgs = true;
                home-manager.extraSpecialArgs = {
                  inherit emacs-sops;
                };
                home-manager.users.jmq =
                  {
                    ...
                  }:
                  {
                    imports = [
                      homeModule
                      (mkHomePackagesModule { inherit localPkgs; })
                      voxtype.homeManagerModules.default
                      rex.homeManagerModules.default
                    ];
                  };
              }
            )
          ];
        };
    in
    perSystem
    // {
      homeConfigurations = {
        "macos-aarch64" = mkMacosHome { system = "aarch64-darwin"; };
        "work-macos-aarch64" = mkMacosHome {
          system = "aarch64-darwin";
          extraModules = [ ./home/hosts/work-macos.nix ];
        };
        "macos-aarch64-bootstrap" = mkMacosHome {
          system = "aarch64-darwin";
          impureUser = true;
        };
        "work-macos-aarch64-bootstrap" = mkMacosHome {
          system = "aarch64-darwin";
          extraModules = [ ./home/hosts/work-macos.nix ];
          impureUser = true;
        };
        "linux-aarch64" = mkHome {
          module = ./home/hosts/jmq-linux.nix;
          pkgs = unfreePkgsBySystem.aarch64-linux;
          localPkgs = unfreeLocalPkgsBySystem.aarch64-linux;
        };
        "linux-aarch64-lite" = mkHome {
          module = ./home/hosts/jmq-linux.nix;
          extraModules = [ liteHomeModule ];
          pkgs = unfreePkgsBySystem.aarch64-linux;
          localPkgs = unfreeLocalPkgsBySystem.aarch64-linux;
        };
        "linux-x86_64" = mkHome {
          module = ./home/hosts/jmq-linux.nix;
          pkgs = unfreePkgsBySystem.x86_64-linux;
          localPkgs = unfreeLocalPkgsBySystem.x86_64-linux;
        };
        "linux-x86_64-lite" = mkHome {
          module = ./home/hosts/jmq-linux.nix;
          extraModules = [ liteHomeModule ];
          pkgs = unfreePkgsBySystem.x86_64-linux;
          localPkgs = unfreeLocalPkgsBySystem.x86_64-linux;
        };
      };

      nixosConfigurations = {
        jmws = mkNixosHost {
          system = "x86_64-linux";
          hostModule = ./nixos/hosts/jmws.nix;
          homeModule = ./home/hosts/jmq-linux.nix;
        };
      };
    };
}
