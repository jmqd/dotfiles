#!/bin/sh
# Test the custom omp magic-words extension end to end against live omp.
#
# Runs an isolated TUI PTY check (animated 24-bit RGB shimmer, spellcheck
# exemption, inline-code exclusion) and an isolated `omp acp` JSON-RPC check
# (new and resumed sessions delivering hidden `flakenosis-notice` messages).
# Reads home/.pi/agent/extensions/magic-words (or EXTENSION_DIR if passed) and
# writes only to temporary directories.

set -u

say() { printf '%s: %s\n' "${0##*/}" "$1" >&2; }
err() {
	say "error: $1"
	exit 1
}
check_cmd() { command -v "$1" >/dev/null 2>&1; }
need_cmd() { check_cmd "$1" || err "need '$1' (command not found)"; }
ensure() { "$@" || err "command failed: $*"; }

usage() {
	cat <<EOF
usage: ${0##*/} [EXTENSION_DIR]

Verify the omp magic-words extension against live omp (interactive TUI shimmer
and ACP session prompt delivery).

EXTENSION_DIR  directory holding index.ts and core.ts (default:
               home/.pi/agent/extensions/magic-words of this repository)
EOF
}

main() {
	case "${1:-}" in
	-h | --help)
		usage
		return 0
		;;
	esac
	need_cmd omp
	need_cmd python3

	repo_root="$(cd "$(dirname "$0")/.." && pwd)" || err "cannot find the repository root"
	ext_dir="${1:-$repo_root/home/.pi/agent/extensions/magic-words}"
	[ -d "$ext_dir" ] || err "no such directory: $ext_dir"

	# -B: leave no __pycache__ in the repository.
	ensure python3 -B "$repo_root/tests/omp-magic-words.py" "$ext_dir"
	say "ok"
}

main "$@" || exit 1
