{ lib, pkgs, ... }:
let
  writingStyle = import ./writing-style.nix;
  renderInstructions = source: pkgs.replaceVars source { inherit writingStyle; };
  agentInstructions = renderInstructions ./.pi/agent/AGENTS.md.in;
  promptRoot = ./.pi/agent/prompts;
  agentPrompts = pkgs.linkFarm "agent-prompts" (
    map (source: {
      # Use evaluation paths on both sides; path interpolation would copy the root to the store.
      name = lib.removeSuffix ".in" (lib.removePrefix "${toString promptRoot}/" (toString source));
      path = if lib.hasSuffix ".in" (toString source) then renderInstructions source else source;
    }) (lib.filesystem.listFilesRecursive promptRoot)
  );
  # clean-stale needs bash 4+; macOS's /bin/bash is 3.2.
  cleanStale = pkgs.writeShellApplication {
    name = "clean-stale";
    text = builtins.readFile ../bin/clean-stale.sh;
  };
in
{
  # Earlier generations linked this whole directory into the store; Home Manager
  # cannot replace that link with the recursive directory and writes through it.
  home.activation.unlinkStoreOmpExtensions = lib.hm.dag.entryBefore [ "checkLinkTargets" ] ''
    ompExtensions="$HOME/.omp/agent/extensions"
    if [[ -L $ompExtensions && $(readlink "$ompExtensions") == /nix/store/* ]]; then
      run unlink "$ompExtensions"
    fi
  '';

  home.file = {
    ".bashrc".source = ../.bashrc;
    ".gdbinit".source = ../.gdbinit;
    ".local/bin/clean-stale".source = "${cleanStale}/bin/clean-stale";
    ".local/bin/linear".source = ../bin/linear;
    ".local/bin/link-private-data".source = ../bin/link-private-data.sh;
    ".local/bin/lint-secrets".source = ../bin/lint-secrets.sh;
    ".local/bin/omp-fan-out".source = ../bin/omp-fan-out.sh;
    ".local/bin/setup-git-hooks".source = ../bin/setup-git-hooks.sh;
    ".sqliterc".source = ../.sqliterc;

    ".claude/CLAUDE.md".source = agentInstructions;
    ".claude/commands/caveman.md".source = ./.pi/agent/skills/caveman.md;
    ".claude/skills/cleanup-review".source = ./.pi/agent/skills/cleanup-review;
    ".claude/skills/japan-land-report".source = ./.pi/agent/skills/japan-land-report;
    ".claude/skills/japan-property-brochure".source = ./.pi/agent/skills/japan-property-brochure;
    ".claude/skills/japan-property-search".source = ./.pi/agent/skills/japan-property-search;
    ".claude/skills/leverage-review".source = ./.pi/agent/skills/leverage-review;
    ".claude/skills/project-plan".source = ./.pi/agent/skills/project-plan;
    ".claude/skills/shell-scripts".source = ./.pi/agent/skills/shell-scripts;
    ".claude/skills/socratic-tutor".source = ./.pi/agent/skills/socratic-tutor;
    ".claude/skills/stylometry".source = ./.pi/agent/skills/stylometry;
    ".codex/AGENTS.md".source = agentInstructions;
    ".codex/config.toml".source = ./codex/config.toml;
    ".codex/prompts/commit.md".source = "${agentPrompts}/commit.md";
    ".codex/prompts/oracle.md".source = ./codex/prompts/oracle.md;
    ".codex/skills/cleanup-review".source = ./.pi/agent/skills/cleanup-review;
    ".codex/skills/japan-land-report".source = ./.pi/agent/skills/japan-land-report;
    ".codex/skills/japan-property-brochure".source = ./.pi/agent/skills/japan-property-brochure;
    ".codex/skills/japan-property-search".source = ./.pi/agent/skills/japan-property-search;
    ".codex/skills/leverage-review".source = ./.pi/agent/skills/leverage-review;
    ".codex/skills/project-plan".source = ./.pi/agent/skills/project-plan;
    ".codex/skills/shell-scripts".source = ./.pi/agent/skills/shell-scripts;
    ".codex/skills/socratic-tutor".source = ./.pi/agent/skills/socratic-tutor;
    ".codex/skills/stylometry".source = ./.pi/agent/skills/stylometry;
    ".gemini/GEMINI.md".source = agentInstructions;
    ".omp/agent/AGENTS.md".source = agentInstructions;
    ".omp/agent/commands/suggest.md".source = "${agentPrompts}/suggest.md";
    ".omp/agent/PERSONALITY.md".text = "${writingStyle}\n";
    ".omp/agent/config.yml".source = ./.omp/agent/config.yml;
    ".omp/agent/skills/cleanup-review".source = ./.pi/agent/skills/cleanup-review;
    ".omp/agent/skills/japan-land-report".source = ./.pi/agent/skills/japan-land-report;
    ".omp/agent/skills/japan-property-brochure".source = ./.pi/agent/skills/japan-property-brochure;
    ".omp/agent/skills/japan-property-search".source = ./.pi/agent/skills/japan-property-search;
    ".omp/agent/skills/leverage-review".source = ./.pi/agent/skills/leverage-review;
    ".omp/agent/skills/project-plan".source = ./.pi/agent/skills/project-plan;
    ".omp/agent/skills/shell-scripts".source = ./.pi/agent/skills/shell-scripts;
    ".omp/agent/skills/socratic-tutor".source = ./.pi/agent/skills/socratic-tutor;
    ".omp/agent/skills/stylometry".source = ./.pi/agent/skills/stylometry;
    ".omp/agent/extensions".source = ./.pi/agent/extensions;
    ".omp/agent/extensions".recursive = true;
    ".pi/agent/AGENTS.md".source = agentInstructions;
    ".pi/agent/keybindings.json".source = ./.pi/agent/keybindings.json;
    ".pi/agent/models.json".source = ./.pi/agent/models.json;
    ".pi/agent/settings.json".source = ./.pi/agent/settings.json;
    ".pi/agent/prompts".source = agentPrompts;
    ".pi/agent/skills".source = ./.pi/agent/skills;
    ".pi/agent/themes".source = ./.pi/agent/themes;
    ".pi/agent/extensions".source = ./.pi/agent/extensions;
  };
}
