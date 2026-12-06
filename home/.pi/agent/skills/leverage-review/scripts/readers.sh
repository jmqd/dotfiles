#!/bin/sh
# Gives the leverage-review brief and a change to several models at once, and
# prints what each returns for an agent to merge. Reads the change on stdin (a
# diff, or a line saying what to read), brief.md and reader.yml from this
# skill, and the repository in the current directory, where each reader gets
# tools that read and search but cannot write. Changes nothing there. Each
# reader is a paid model call. The prompt and each answer are kept in a new
# temporary directory, named on stderr.
set -u

DEFAULT_MODELS="anthropic/claude-opus-5-5:medium,antigravity-cli/gemini-4-neon:medium"
DEFAULT_LIMIT="10m"
# Past this many bytes a change is too large to judge whole.
MAX_CHANGE_BYTES=600000

usage() {
	cat <<EOF
usage: git diff RANGE | ${0##*/} [-m MODEL[,MODEL...]] [-t DURATION]
       echo "Read src/review as it stands." | ${0##*/}

Give the leverage-review brief and the change on stdin to each MODEL, alone and
at the same time, in the repository of the current directory. Print each
reader's map and queue under a line naming it. A reader that fails, or whose
reply holds no queue, is reported as FAILED in its place; the exit status is
non-zero only when none answered.

Options:
  -m MODELS    omp models, comma-separated
               (default: $DEFAULT_MODELS)
  -t DURATION  longest a reader may take, as omp's --max-time reads it
               (default: $DEFAULT_LIMIT)
  -h           print this and exit
EOF
}

say() { printf '%s: %s\n' "${0##*/}" "$1" >&2; }
err() {
	say "error: $1"
	exit 1
}
check_cmd() { command -v "$1" >/dev/null 2>&1; }
need_cmd() { check_cmd "$1" || err "need '$1' (command not found)"; }

# Writes the prompt every reader gets: the brief, then the change.
write_prompt() {
	{
		cat "$brief" || return 1
		printf '\n## Under review\n\n'
		printf 'You are in the repository under review, with tools that read and search it.\n'
		printf 'Read around the change before judging it: callers, stored data, neighbouring\n'
		printf 'modules. Cite only lines you have read.\n\n'
		cat "$change" || return 1
	} >"$prompt"
}

# Starts the reader `$1` in the background; its files begin with `$2`.
start_reader() {
	omp -p --no-session --no-title --no-extensions --no-skills \
		--tools read,grep,glob --config "$settings" --max-time "$limit" \
		--model "$1" <"$prompt" >"$2.md" 2>"$2.err" &
	printf '%s\n' "$!" >"$2.pid"
	printf '%s\n' "$1" >"$2.model"
}

# Waits for the reader whose files begin with `$1` and prints its answer, or
# why there is none. Returns 0 when it answered.
report_reader() {
	reader=$(cat "$1.model")
	printf '\n===== reader: %s =====\n\n' "$reader"
	# omp exits 0 when its provider refuses or its time runs out, and prints
	# the reason where the answer would be. The brief asks for a queue, so a
	# reply without one is no answer.
	if wait "$(cat "$1.pid")" && grep -qi 'queue' "$1.md"; then
		cat "$1.md"
		return 0
	fi
	why=$(grep -v '^[[:space:]]*$' "$1.md" | head -n 1)
	printf 'FAILED: %s\n' "${why:-no answer}"
	say "reader $reader failed: ${why:-no answer}"
	return 1
}

main() {
	models=$DEFAULT_MODELS
	limit=$DEFAULT_LIMIT
	while getopts "m:t:h" option; do
		case "$option" in
		m) models=$OPTARG ;;
		t) limit=$OPTARG ;;
		h)
			usage
			exit 0
			;;
		*)
			usage >&2
			exit 2
			;;
		esac
	done
	shift $((OPTIND - 1))
	[ "$#" -eq 0 ] || err "unexpected argument '$1': the change is read on stdin"
	if [ -t 0 ]; then
		err "nothing on stdin: pipe in a diff, or a line saying what to read"
	fi

	need_cmd omp
	need_cmd mktemp

	skill=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd) || err "cannot find the skill beside $0"
	brief="$skill/brief.md"
	settings="$skill/scripts/reader.yml"
	[ -r "$brief" ] || err "cannot read $brief"
	[ -r "$settings" ] || err "cannot read $settings"

	work=$(mktemp -d "${TMPDIR:-/tmp}/leverage-review.XXXXXX") || err "cannot make a temporary directory"
	change="$work/change"
	prompt="$work/prompt.md"
	cat >"$change" || err "cannot read the change from stdin"
	[ -s "$change" ] || err "nothing on stdin: pipe in a diff, or a line saying what to read"
	bytes=$(wc -c <"$change" | tr -d '[:space:]')
	if [ "$bytes" -gt "$MAX_CHANGE_BYTES" ]; then
		err "the change is $bytes bytes, more than $MAX_CHANGE_BYTES: narrow the scope"
	fi
	write_prompt || err "cannot write $prompt"

	count=0
	rest=$models
	while [ -n "$rest" ]; do
		model=${rest%%,*}
		case "$rest" in
		*,*) rest=${rest#*,} ;;
		*) rest="" ;;
		esac
		[ -n "$model" ] || continue
		count=$((count + 1))
		start_reader "$model" "$work/reader-$count"
	done
	[ "$count" -gt 0 ] || err "no model named"
	say "$count reader(s) started; the prompt and their answers are in $work"

	answered=0
	n=1
	while [ "$n" -le "$count" ]; do
		if report_reader "$work/reader-$n"; then
			answered=$((answered + 1))
		fi
		n=$((n + 1))
	done
	[ "$answered" -gt 0 ] || err "no reader answered"
}

main "$@" || exit 1
