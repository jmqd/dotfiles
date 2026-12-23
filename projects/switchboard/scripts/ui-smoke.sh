#!/bin/sh
# Checks the switchboard page's layout in a real browser.
#
# Serves a throwaway daemon on a free loopback port, over fixture sessions
# and stand-ins for omp, gh, git and every other program it runs, so it
# reads nothing of yours and never reaches the network. Playwright's
# Chromium then visits home, a session's Chat and Details tabs, a pull
# request and the graph at 1365x768, 1024x700 and 800x900, asserts their
# geometry and saves a screenshot of each.
#
# Changes nothing outside the output directory, its temporary directory
# (moved to the Trash on exit), tests/ui/node_modules, cargo's target
# directory and Playwright's browser cache. Exits non-zero when an
# assertion fails.

set -u

usage() {
    cat <<EOF
Usage: ${0##*/} [--bin <switchboard>] [--out <dir>]

Checks the switchboard page's layout in Chromium at three window sizes.

Options:
  --bin <path>   switchboard binary to serve
                 [default: build with cargo, use target/debug/switchboard]
  --out <dir>    directory for the screenshots
                 [default: <project>/target/ui-smoke]
  -h, --help     print this help

Node comes from the nixpkgs this repository's flake pins; Playwright is the
version tests/ui/package-lock.json pins, with the Chromium it names.
EOF
}

say() { printf '%s: %s\n' "${0##*/}" "$1" >&2; }
err() { say "error: $1"; exit 1; }
check_cmd() { command -v "$1" >/dev/null 2>&1; }
need_cmd() { check_cmd "$1" || err "need '$1' (command not found)"; }
ensure() { "$@" || err "command failed: $*"; }
ignore() { "$@"; }

daemon_pid=
tmp=

cleanup() {
    if [ -n "$daemon_pid" ]; then
        ignore kill "$daemon_pid" 2>/dev/null
        ignore wait "$daemon_pid" 2>/dev/null
    fi
    if [ -n "$tmp" ] && [ -d "$tmp" ]; then
        ignore trash "$tmp"
    fi
}

# Puts the flake-pinned Node on PATH.
use_node() {
    _repo=$1
    _node=$(nix build --no-link --print-out-paths --inputs-from "$_repo" nixpkgs#nodejs_26) ||
        err "could not build nodejs_26 from the flake's nixpkgs"
    PATH="$_node/bin:$PATH"
    export PATH
}

# Runs switchboard over the fixture world in $1, reading nothing of the
# user's. It execs, so the caller runs it in a subshell; backgrounded, $! is
# then the daemon itself.
run_switchboard() {
    _world=$1
    shift
    exec env -u XDG_STATE_HOME -u SWITCHBOARD_STATE_DIR HOME="$_world/home" "$bin" \
        --state-dir "$_world/state" \
        --agent-dir "$_world/agent" \
        --archive-dir "$_world/archive" \
        --claude-dir "$_world/home/.claude" \
        --agy-dir "$_world/home/.gemini/antigravity-cli" \
        --gemini-dir "$_world/home/.gemini" \
        --codex-dir "$_world/home/.codex" \
        --omp-bin "$_world/bin/omp" \
        --gh-bin "$_world/bin/gh" \
        --git-bin "$_world/bin/git" \
        --trueflow-bin "$_world/bin/fail" \
        --claude-bin "$_world/bin/fail" \
        --claude-acp-bin "$_world/bin/fail" \
        --agy-bin "$_world/bin/fail" \
        --gemini-bin "$_world/bin/fail" \
        --lsof-bin "$_world/bin/fail" \
        --open-bin "$_world/bin/fail" \
        --editor-bin "$_world/bin/fail" \
        --model mock \
        --project-model mock \
        --no-review-queue \
        "$@"
}

# Prints the port of the daemon whose stdout goes to $1, once it listens.
wait_for_port() {
    _out=$1
    _tries=0
    while [ "$_tries" -lt 300 ]; do
        if [ -s "$_out" ]; then
            _line=$(head -n 1 "$_out")
            printf '%s\n' "${_line##*:}"
            return 0
        fi
        kill -0 "$daemon_pid" 2>/dev/null || return 1
        sleep 0.1
        _tries=$((_tries + 1))
    done
    return 1
}

main() {
    bin=
    out=
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                usage
                return 0
                ;;
            --bin)
                [ $# -ge 2 ] || err "--bin needs a path"
                bin=$2
                shift 2
                ;;
            --out)
                [ $# -ge 2 ] || err "--out needs a directory"
                out=$2
                shift 2
                ;;
            *)
                usage >&2
                err "unknown argument: $1"
                ;;
        esac
    done

    need_cmd nix
    need_cmd mktemp
    need_cmd trash
    need_cmd head

    project=$(cd "$(dirname "$0")/.." && pwd -P) || err "cannot find the project directory"
    repo=$(cd "$project/../.." && pwd -P) || err "cannot find the repository"
    ui="$project/tests/ui"
    [ -n "$out" ] || out="$project/target/ui-smoke"

    if [ -z "$bin" ]; then
        need_cmd cargo
        say "building switchboard"
        ensure cargo build --quiet --manifest-path "$project/Cargo.toml"
        bin="$project/target/debug/switchboard"
    fi
    [ -x "$bin" ] || err "not an executable: $bin"

    use_node "$repo"
    need_cmd node
    need_cmd npm
    say "installing Playwright $(node -p 'require(process.argv[1]).devDependencies.playwright' "$ui/package.json")"
    (cd "$ui" && npm ci --no-audit --no-fund --loglevel=error) || err "npm ci failed in $ui"
    ensure "$ui/node_modules/.bin/playwright" install --only-shell chromium

    tmp=$(mktemp -d) || err "cannot make a temporary directory"
    trap cleanup EXIT
    trap 'exit 1' INT TERM HUP
    # Real paths: the daemon compares the worktree paths git prints.
    tmp=$(cd "$tmp" && pwd -P) || err "cannot resolve $tmp"
    world="$tmp/world"
    ensure mkdir "$world"
    ensure node "$ui/fixture.mjs" "$world"

    run_switchboard "$world" serve --port 0 --poll-seconds 3600 >"$tmp/serve.out" 2>"$tmp/serve.log" &
    daemon_pid=$!
    port=$(wait_for_port "$tmp/serve.out") || {
        cat "$tmp/serve.log" >&2
        err "the daemon did not start"
    }
    say "daemon serving on port $port"

    # The login URL carries the token: it goes to a private file, never to
    # the terminal.
    (umask 077 && run_switchboard "$world" login-url --port "$port" >"$tmp/login-url") ||
        err "switchboard login-url failed"

    ensure mkdir -p "$out"
    if node "$ui/smoke.mjs" --url-file "$tmp/login-url" --out "$out"; then
        say "all checks passed; screenshots in $out"
    else
        say "daemon log:"
        ignore cat "$tmp/serve.log" >&2
        err "checks failed; screenshots in $out"
    fi
}

main "$@" || exit 1
