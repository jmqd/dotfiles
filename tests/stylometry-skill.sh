#!/bin/sh
# Test the stylometry skill.
#
# Runs the skill's Python unit tests and checks that every rule ID cited in
# SKILL.md and stylo.py is defined in rules.md. Reads the skill under
# home/.pi/agent/skills of this repository, or the directory given as the first
# argument. Changes nothing: the unit tests write only to temporary directories
# and read no network.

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
usage: ${0##*/} [SKILL_DIR]

Run the unit tests of the stylometry skill and check the rule IDs it cites.

SKILL_DIR  the stylometry skill (default: home/.pi/agent/skills/stylometry of
           the repository this script is in)
EOF
}

cited_rules_exist() {
	cited="$(grep -ohE '\b(ASK|TEXT|SIZE|MARK|TEST|CLAIM|RISK)-[0-9]+\b' \
		"$1/SKILL.md" "$1/scripts/stylo.py" "$1/rules.md" | sort -u)"
	[ -n "$cited" ] || err "no rule IDs found in $1"
	for id in $cited; do
		grep -qE "^[0-9]+\. \*\*$id\*\* " "$1/rules.md" || err "$id is cited but not defined in rules.md"
	done
}

main() {
	case "${1:-}" in
	-h | --help)
		usage
		return 0
		;;
	esac
	need_cmd python3
	need_cmd grep

	repo_root="$(cd "$(dirname "$0")/.." && pwd)" || err "cannot find the repository root"
	skill="${1:-$repo_root/home/.pi/agent/skills/stylometry}"
	[ -d "$skill" ] || err "no such directory: $skill"

	cited_rules_exist "$skill"
	# -B: leave no __pycache__ in the repository.
	ensure python3 -B -m unittest discover -s "$skill/tests"
	say "ok"
}

main "$@" || exit 1
