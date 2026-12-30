#!/usr/bin/env bash
# Deletes regenerable files that nothing has touched for a while. Runs on
# macOS and Linux with bash 4+ and either GNU or BSD userland tools.
set -euo pipefail

# Path sets are associative arrays, which bash 3.2 (macOS /bin/bash) lacks.
if [ "${BASH_VERSINFO[0]}" -lt 4 ]; then
	printf 'clean-stale: needs bash 4 or later, not %s\n' "$BASH_VERSION" >&2
	exit 1
fi

readonly default_age=36h
# The README's policy: the current generation and four rollbacks.
readonly keep_generations=5
readonly tab=$'\t'
readonly nl=$'\n'

# check_plannable verdicts that prefetch_plannable computed ahead (1 or
# 0), and the paths of planned rows that delete a whole tree.
declare -A plannable_verdict=() planned_dirs=()

usage() {
	cat <<EOF
usage: $(basename "$0") [-n | --dry-run] [-y | --yes] [--age AGE] [--root DIR]...

Delete regenerable files that nothing has touched for AGE (default
${default_age}). The plan is printed first; nothing is deleted until you
confirm it.

Deletes, once idle for AGE:
  - Rust target dirs, or the idle profiles and task dirs inside them,
    also where cargo left no cache tag; in a profile still being built,
    the incremental sessions, test binaries, and object files idle for
    AGE, unless a process has the profile open
  - other tagged build caches (.pytest_cache, .mypy_cache, ...)
  - per-app caches in ~/Library/Caches and ~/.cache, the caches of
    Chromium and Electron profiles (Cache, Code Cache, CacheStorage, ...),
    package caches (npm, bun, yarn, Go modules, rustup downloads, pnpm
    stores that no install links into), Xcode DerivedData
  - your files in the temp directories
  - linked git worktrees that are clean, whose HEAD a branch, tag, or
    remote holds, and whose ignored files are all build output
  - linked git worktrees whose whole diff from the default branch
    (commits, uncommitted changes, untracked files) that branch already
    holds, locally or on origin, as after a squash merge (git worktree
    remove --force); a path changed there since keeps the worktree
  - omp task copies whose owning process has exited
  - git worktree entries whose directories are gone
  - nix result* out-links and direnv layout dirs (.direnv), except dev
    shells of projects a process works in
  - nix profile generations past the newest ${keep_generations}
  - idle dylint drivers, then versioned rustup toolchains (1.85.0,
    nightly-2026-01-01) that no default, override, rust-toolchain file,
    or remaining dylint driver selects

Then runs the garbage collectors it finds: docker and podman image prune
(images no container uses, created before AGE ago) and docker builder
prune (build cache unused for AGE), keeping containers, networks, and
volumes; with a nightly cargo already installed, cargo clean gc for
extracted crate sources and git checkouts unused for AGE; flatpak
uninstall --unused; xcrun simctl delete unavailable; and nix-store --gc
last.

Keeps anything written, renamed, or held open by a process within AGE;
anything containing a socket or FIFO; empty files and directories; caches
that hold installs or models (playwright, puppeteer, huggingface, ...);
anything in the trash; any git checkout with uncommitted changes,
stashes, or commits no remote or tag holds, unless it is a linked
worktree whose diff the default branch holds; disk images of container
VMs, which it only lists once idle; and, without inspecting
it, any git checkout whose own config could make git run a command
(filters, diff or merge drivers, includes). Reads count only where the
filesystem records them: Linux relatime records at most one read a day,
and macOS records only the first read after each change.

Runs that delete take a lock in \${XDG_STATE_HOME:-~/.local/state}, so a
second one exits at once; dry runs never wait for it.

options:
  -n, --dry-run   print the plan and exit
  -y, --yes       delete without asking (required when stdin is not a TTY)
      --age AGE   idle threshold: N or Nh hours, Nd days (default ${default_age})
      --root DIR  search DIR for projects instead of \$HOME (repeatable)
  -h, --help      show this help
EOF
}

main() {
	parse_args "$@"
	detect_environment
	trap cleanup EXIT
	if [ "$dry_run" -eq 0 ]; then
		acquire_lock
	fi
	prepare_run
	printf 'clean-stale: looking for files idle for %s (untouched since %s)\n' \
		"$age" "$(date_at "$cutoff_epoch" '+%Y-%m-%d %H:%M')"

	section "scanning ${search_roots[*]}${temp_roots[*]:+ ${temp_roots[*]}}"
	build_plan
	local count total_kb
	count="$(awk 'END { print NR }' "$work/sized")"
	total_kb="$(awk -F '\t' '{ s += $1 } END { print s + 0 }' "$work/sized")"
	if [ "$count" -eq 0 ]; then
		section "nothing idle for $age"
		print_notes
		return 0
	fi
	section "plan: $count items, $(human_kb "$total_kb")"
	print_plan
	print_notes

	if [ "$dry_run" -eq 1 ]; then
		printf '\ndry run: nothing deleted\n'
		return 0
	fi
	if [ "$assume_yes" -ne 1 ]; then
		if [ ! -t 0 ]; then
			printf 'clean-stale: stdin is not a terminal; rerun with --yes to delete\n' >&2
			return 1
		fi
		local reply
		printf '\nDelete these %s items? [y/N] ' "$count"
		read -r reply || reply=""
		case "$reply" in
		y | Y | yes | YES) ;;
		*)
			printf 'nothing deleted\n'
			return 0
			;;
		esac
	fi

	local free_before
	free_before="$(free_kb)"
	section "deleting"
	execute_plan
	section "summary"
	printf 'done %s of %s items (%s); free space %s -> %s\n' \
		"$done_items" "$count" "$(human_kb "$deleted_kb")" \
		"$(human_kb "$free_before")" "$(human_kb "$(free_kb)")"
	if [ "$failures" -gt 0 ]; then
		printf 'failures: %s\n' "$failures"
		return 1
	fi
}

# Writes the sized plan to $work/sized. Each step sees what earlier ones
# planned: worktrees come after the caches that may hold them, prunes
# after the worktrees they cover, toolchains after the pins and drivers
# that select them, and collectors last.
build_plan() {
	snapshot_open_paths
	{
		discover
		discover_cache_checkouts
	} | classify_discoveries
	find_contained_checkouts
	plan_rust_targets
	plan_cargo_profiles
	plan_build_caches
	if [ "$os" = Darwin ]; then
		plan_cache_root "$home/Library/Caches"
		plan_chromium_caches "$home/Library/Application Support"
	else
		plan_chromium_caches "${XDG_CONFIG_HOME:-$home/.config}"
	fi
	plan_cache_root "$cache_home"
	plan_package_caches
	plan_each tmp temp_entries
	plan_entries xcode "$home/Library/Developer/Xcode/DerivedData"
	plan_omp_isolation
	plan_worktrees
	plan_worktree_prunes
	plan_nix_roots
	plan_nix_generations
	plan_dylint_drivers
	plan_rustup_toolchains
	plan_collectors
	note_vm_disks
	dedupe_plan
	size_plan
	# Round up so our last planning reads fall before the mark.
	set_mtime "$(($(current_epoch) + 1))" "$plan_done"
}

# --- Options and environment ---

parse_args() {
	dry_run=0
	assume_yes=0
	age="$default_age"
	roots=()
	while [ $# -gt 0 ]; do
		case "$1" in
		-n | --dry-run) dry_run=1 ;;
		-y | --yes) assume_yes=1 ;;
		--age)
			[ $# -ge 2 ] || die "--age needs a value"
			age="$2"
			shift
			;;
		--age=*) age="${1#--age=}" ;;
		--root)
			[ $# -ge 2 ] || die "--root needs a directory"
			roots+=("$2")
			shift
			;;
		--root=*) roots+=("${1#--root=}") ;;
		-h | --help)
			usage
			exit 0
			;;
		*)
			usage >&2
			exit 2
			;;
		esac
		shift
	done
	age_minutes="$(parse_age_minutes "$age")" || die "invalid --age '$age' (use N, Nh, or Nd)"
}

# Resolves the directories this run searches and probes the platform's
# tools.
detect_environment() {
	local root resolved
	uid="$(id -u)"
	os="$(uname -s)"
	home="$(canonical_dir "$HOME")" || die "cannot resolve HOME ($HOME)"
	cache_home="${XDG_CACHE_HOME:-$home/.cache}"
	data_home="${XDG_DATA_HOME:-$home/.local/share}"
	cargo_home="${CARGO_HOME:-$home/.cargo}"
	rustup_home="${RUSTUP_HOME:-$home/.rustup}"
	dylint_drivers="${DYLINT_DRIVER_PATH:-$home/.dylint_drivers}"

	if [ ${#roots[@]} -eq 0 ]; then
		roots=("$home")
	fi
	search_roots=()
	for root in "${roots[@]}"; do
		resolved="$(canonical_dir "$root")" || die "not a directory: $root"
		search_roots+=("$resolved")
	done
	resolve_temp_roots

	if date --version >/dev/null 2>&1; then
		gnu_date=1
	else
		gnu_date=0
	fi
	if stat -c %d / >/dev/null 2>&1; then
		gnu_stat=1
	else
		gnu_stat=0
	fi
	if rm --version >/dev/null 2>&1; then
		rm_one_fs=--one-file-system
	else
		rm_one_fs=-x
	fi
	have_git=0
	if command -v git >/dev/null 2>&1; then
		have_git=1
	fi
	# omp_owner_alive needs process start times; BusyBox ps has no lstart.
	have_ps=0
	if [ -n "$(ps -o lstart= -p $$ 2>/dev/null)" ]; then
		have_ps=1
	fi
	# Filesystem walks run this many at a time.
	parallel_jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || true)"
	case "$parallel_jobs" in '' | 0 | *[!0-9]*) parallel_jobs=4 ;; esac
}

# Sets temp_roots to the distinct temp dirs that neither hold HOME nor
# sit in it: every idle entry of a temp root goes.
resolve_temp_roots() {
	local dir resolved existing known
	temp_roots=()
	while IFS= read -r dir; do
		[ -n "$dir" ] || continue
		resolved="$(canonical_dir "$dir")" || continue
		case "$resolved" in
		/ | "$home" | "$home"/*)
			warn "skipping temp dir $resolved: it is / or inside HOME"
			continue
			;;
		esac
		case "$home/" in
		"$resolved"/*)
			warn "skipping temp dir $resolved: it contains HOME"
			continue
			;;
		esac
		known=0
		for existing in ${temp_roots[@]+"${temp_roots[@]}"}; do
			if [ "$existing" = "$resolved" ]; then
				known=1
			fi
		done
		if [ "$known" -eq 0 ]; then
			temp_roots+=("$resolved")
		fi
	done < <(temp_candidates)
}

# System temp directories only: an arbitrary TMPDIR could be a project tree.
# CLEAN_STALE_TEMP_ROOTS (colon-separated) replaces them for tests.
temp_candidates() {
	if [ -n "${CLEAN_STALE_TEMP_ROOTS+x}" ]; then
		printf '%s\n' "$CLEAN_STALE_TEMP_ROOTS" | tr ':' '\n'
		return
	fi
	if [ "$os" = Darwin ]; then
		getconf DARWIN_USER_TEMP_DIR 2>/dev/null || true
	fi
	printf '%s\n' /tmp /var/tmp
}

# Creates the work dir, fixes the clock, and starts the run state empty.
prepare_run() {
	work="$(mktemp -d "${TMPDIR:-/tmp}/clean-stale.XXXXXX")"
	plan="$work/plan"
	open_paths="$work/open-paths"
	notes="$work/notes"
	contained="$work/contained"
	: >"$plan"
	: >"$notes"

	# CLEAN_STALE_NOW (epoch seconds) moves the clock for tests.
	now="${CLEAN_STALE_NOW:-$(date +%s)}"
	case "$now" in '' | *[!0-9]*) die "CLEAN_STALE_NOW must be epoch seconds" ;; esac
	cutoff_epoch=$((now - age_minutes * 60))
	git_expire="$(date_at "$cutoff_epoch" -u '+%Y-%m-%d %H:%M:%S +0000')"

	# Reference files for find's -newer tests. A read counts as use only
	# inside a window: from the cutoff to the start of the scan while
	# planning, and after planning while deleting. Reads that git makes
	# during this run (racily clean files, copied repos) then do not count.
	cutoff="$work/cutoff"
	scan_start="$work/scan-start"
	plan_done="$work/plan-done"
	set_mtime "$cutoff_epoch" "$cutoff"
	set_mtime "$now" "$scan_start"
	reads_after="$cutoff"
	reads_before="$scan_start"

	planned_dirs=()
	forget_verdicts
	forget_assessments
	failures=0
	done_items=0
	deleted_kb=0
}

# Takes the run lock, a symlink to this run's pid, so that runs that
# delete never overlap. A lock whose run has exited is taken over.
acquire_lock() {
	local dir="${XDG_STATE_HOME:-$home/.local/state}" holder
	mkdir -p "$dir" || die "cannot create $dir"
	if ! ln -s "$$" "$dir/clean-stale.lock" 2>/dev/null; then
		holder="$(readlink "$dir/clean-stale.lock" 2>/dev/null || true)"
		if [[ "$holder" =~ ^[1-9][0-9]*$ ]] && kill -0 "$holder" 2>/dev/null; then
			printf 'clean-stale: another run (pid %s) holds %s\n' "$holder" "$dir/clean-stale.lock" >&2
			exit 1
		fi
		warn "taking over the lock of exited run ${holder:-unknown}"
		rm -f "$dir/clean-stale.lock"
		if ! ln -s "$$" "$dir/clean-stale.lock" 2>/dev/null; then
			printf 'clean-stale: another run took %s\n' "$dir/clean-stale.lock" >&2
			exit 1
		fi
	fi
	lock="$dir/clean-stale.lock"
}

# Removes what this run created: the work dir and the run lock.
cleanup() {
	if [ -n "${work:-}" ]; then
		rm -rf "$work"
	fi
	if [ -n "${lock:-}" ]; then
		rm -f "$lock"
	fi
}

# --- Idle and in-use checks ---

# Succeeds when nothing at or below PATH was modified or changed after the
# cutoff, no file there was read inside the read window, and no socket or
# FIFO lives there. A tree we cannot fully read counts as busy. Reads of
# what this tool reads itself (cache tags, omp owner records, toolchain
# pins, git metadata) never count; Linux relatime records those reads, so
# a run would otherwise mark them busy for the next run.
is_idle() {
	local hit window=(
		! -type d ! -name CACHEDIR.TAG ! -name .omp-isolation-owner.json
		! -name rust-toolchain ! -name rust-toolchain.toml
		! -name '.git*' ! -path '*/.git/*' -neweram "$reads_after"
	)
	if [ -n "$reads_before" ]; then
		window+=(! -neweram "$reads_before")
	fi
	hit="$(find "$1" -xdev \( -type s -o -type p -o -newermm "$cutoff" -o -newercm "$cutoff" -o \( "${window[@]}" \) \) -print -quit 2>/dev/null)" || return 1
	[ -z "$hit" ]
}

# Prints the directory prefixes under which in_use may be queried.
open_path_roots() {
	local dir resolved
	{
		printf '%s\n' "$home" ${search_roots[@]+"${search_roots[@]}"} ${temp_roots[@]+"${temp_roots[@]}"} \
			"$cache_home" "$data_home" "$cargo_home" "$rustup_home" "$dylint_drivers" \
			"${XDG_CONFIG_HOME:-$home/.config}"
		package_caches
	} | while IFS= read -r dir; do
		[ -n "$dir" ] || continue
		dir="${dir%/}"
		[ -n "$dir" ] || dir="/"
		printf '%s\n' "$dir"
		if resolved="$(canonical_dir "$dir")" && [ "$resolved" != "$dir" ]; then
			printf '%s\n' "$resolved"
		fi
	done
}

# Lists every path our processes hold open or work in, plus all parents,
# so a directory is in use exactly when its path appears. Only absolute
# paths under monitored roots count: /proc also links to sockets, pipes,
# and anonymous inodes.
snapshot_open_paths() {
	local is_lsof=0 roots
	roots="$(open_path_roots)"
	if command -v lsof >/dev/null 2>&1; then
		is_lsof=1
	fi
	{
		if [ "$is_lsof" -eq 1 ]; then
			lsof -nP -w -u "$uid" -Fn 2>/dev/null || true
		elif [ -d /proc/self/fd ]; then
			local proc
			for proc in /proc/[0-9]*; do
				[ -O "$proc" ] || continue
				readlink -- "$proc/cwd" "$proc/exe" "$proc"/fd/* 2>/dev/null || true
			done
		else
			warn "cannot list open files (no lsof or /proc); relying on timestamps alone"
		fi
	} | ROOTS="$roots" awk -v is_lsof="$is_lsof" '
		BEGIN {
			n = split(ENVIRON["ROOTS"], raw, "\n")
			nr = 0
			all = 0
			for (i = 1; i <= n; i++) {
				if (raw[i] == "") continue
				if (raw[i] == "/") { all = 1; break }
				if (!rseen[raw[i]]++) {
					nr++
					r[nr] = raw[i]
					rs[nr] = raw[i] "/"
					rl[nr] = length(rs[nr])
				}
			}
		}
		function under_root(path,    i) {
			if (all) return 1
			for (i = 1; i <= nr; i++) {
				if (path == r[i] || substr(path, 1, rl[i]) == rs[i]) return 1
			}
			return 0
		}
		{
			if (is_lsof) {
				if (substr($0, 1, 2) != "n/") next
				p = substr($0, 2)
			} else {
				if (substr($0, 1, 1) != "/") next
				p = $0
			}
			sub(/ \(deleted\)$/, "", p)
			if (!under_root(p)) next
			while (p != "" && p != "/" && !seen[p]++) {
				print p
				sub(/\/[^\/]*$/, "", p)
			}
		}
	' >"$open_paths"
}

in_use() {
	[ -s "$open_paths" ] && grep -Fxq -- "$1" "$open_paths"
}

# Rejects names that would break the tab- and newline-separated plan.
safe_path() {
	case "$1" in *"$nl"* | *"$tab"*) return 1 ;; esac
}

# Succeeds when PATH is a non-empty regular file or directory that we own,
# sits on its parent's filesystem, is not held open, and is idle.
check_plannable() {
	local path="$1"
	[ ! -L "$path" ] || return 1
	if [ -d "$path" ]; then
		[ -n "$(find "$path" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ] || return 1
		on_parent_fs "$path" || return 1
	elif [ -f "$path" ]; then
		[ -s "$path" ] || return 1
	else
		return 1
	fi
	[ -O "$path" ] || return 1
	! in_use "$path" || return 1
	is_idle "$path"
}

# Verdicts prefetch_plannable computed ahead. execute_plan clears them, so
# each deletion rechecks its path just before it acts.
forget_verdicts() {
	plannable_verdict=()
}

plannable() {
	case "${plannable_verdict[$1]-}" in
	1) return 0 ;;
	0) return 1 ;;
	esac
	check_plannable "$1"
}

# Prints check_plannable's verdict on each argument: 1 or 0, a tab, and
# the path.
probe_paths() {
	local path
	for path; do
		if check_plannable "$path"; then
			printf '1\t%s\n' "$path"
		else
			printf '0\t%s\n' "$path"
		fi
	done
}

# Runs bash CODE on the NUL-separated arguments on stdin, at most COUNT
# per run and $parallel_jobs runs at a time, then prints all output. Each
# run writes its own file: POSIX keeps concurrent pipe writes whole only
# up to PIPE_BUF (512 bytes on macOS), and find writes larger blocks.
# With no arguments it runs nothing; GNU xargs would run CODE once.
parallel_runs() {
	local count="$1" code="$2" out
	out="$(mktemp -d "$work/runs.XXXXXX")"
	cat >"$out.args"
	[ -s "$out.args" ] || return 0
	xargs -0 -n "$count" -P "$parallel_jobs" "$BASH" -c "{
$code
} >>\"\$0/\$\$\"" "$out" <"$out.args" 2>/dev/null || true
	find "$out" -type f -exec cat {} + 2>/dev/null || true
}

# Runs check_plannable on the NUL-separated paths on stdin, in parallel,
# and caches the results for plannable. Paths it skips or misses are
# checked when plannable asks.
prefetch_plannable() {
	local probe path ok batch
	local -A seen=()
	local paths=()
	while IFS= read -r -d '' path; do
		safe_path "$path" || continue
		[ -z "${plannable_verdict[$path]+x}${seen[$path]+x}" ] || continue
		seen[$path]=1
		paths+=("$path")
	done
	[ "${#paths[@]}" -gt 0 ] || return 0
	if [ "${#paths[@]}" -le 2 ]; then
		for path in "${paths[@]}"; do
			if check_plannable "$path"; then
				plannable_verdict[$path]=1
			else
				plannable_verdict[$path]=0
			fi
		done
		return 0
	fi
	batch=$(((${#paths[@]} + parallel_jobs - 1) / parallel_jobs))
	if [ "$batch" -gt 8 ]; then
		batch=8
	fi
	probe="$(declare -p cutoff reads_after reads_before open_paths gnu_stat)
$(declare -f probe_paths check_plannable is_idle in_use on_parent_fs)
probe_paths \"\$@\""
	while IFS="$tab" read -r ok path; do
		plannable_verdict[$path]="$ok"
	done < <(printf '%s\0' "${paths[@]}" | parallel_runs "$batch" "$probe")
}

# Prefetches the paths listed one per line in FILE.
prefetch_listed() {
	prefetch_plannable < <(tr '\n' '\0' <"$1")
}

# --- The plan ---

add() {
	printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "${4:-}" >>"$plan"
	if deletes_tree "$1"; then
		planned_dirs[$3]=1
	fi
}

# Plan methods whose row deletes the tree at its path, for bash and awk.
readonly tree_methods="path worktree merged-worktree toolchain"
readonly awk_trees='BEGIN { n = split(trees, m, " "); for (i = 1; i <= n; i++) tree[m[i]] = 1 }'

deletes_tree() {
	case " $tree_methods " in *" $1 "*) ;; *) return 1 ;; esac
}

# Records an idle path kept because deleting it could lose work.
note() {
	printf '%s\t%s\n' "$1" "$2" >>"$notes"
}

under_planned() {
	local parent="$1"
	while parent="${parent%/*}" && [ -n "$parent" ]; do
		[ -z "${planned_dirs[$parent]+x}" ] || return 0
	done
	return 1
}

children() {
	find "$1" -mindepth 1 -maxdepth 1 "${@:2}" -print0 2>/dev/null
}

# --- Git checkouts ---

# Runs git read-only in a checkout or repository: no optional locks (so no
# index refresh), no fsmonitor daemon, and untranslated messages.
git_in() {
	local dir="$1"
	shift
	LC_ALL=C GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1 git -C "$dir" -c core.fsmonitor=false -c protocol.allow=never "$@"
}

git_repo() {
	local repo="$1"
	shift
	LC_ALL=C GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1 git --git-dir="$repo" -c core.fsmonitor=false -c protocol.allow=never "$@"
}

# Config keys that make git run a command: filters run while status,
# diff, and hash-object read files, promisor/remote settings run upload-pack
# or ssh on lazy fetch, and an include can pull in any of them. git_in
# already disables fsmonitor, lazy fetches, and protocols, and none of the
# commands this tool runs fires a hook.
readonly command_keys='^(filter\..*\.(clean|smudge|process)|diff\..*\.(textconv|command)|merge\..*\.driver|include(if\..*)?\.path|extensions\.partialclone|remote\..*\.(promisor|uploadpack)|core\.(sshcommand|gitproxy|alternaterefscommand)|protocol\..*\.allow)$'

# Succeeds when git config FILE sets a key in command_keys or cannot be
# read; fails when FILE is absent or sets none.
config_runs_commands() {
	local status=0
	[ -e "$1" ] || return 1
	[ -r "$1" ] || return 0
	git config --file "$1" --name-only --get-regexp "$command_keys" >/dev/null 2>&1 || status=$?
	[ "$status" -ne 1 ]
}

# Succeeds when the checkout at DIR has submodules or embedded
# repositories (a .gitmodules file or a gitlink in its index), or when
# its index cannot be listed.
has_submodules() {
	[ ! -e "$1/.gitmodules" ] || return 0
	git_in "$1" ls-files --stage >"$work/stage" 2>/dev/null || return 0
	grep -q '^160000 ' "$work/stage"
}

# Prints the refs of the default branch of the checkout at DIR that
# exist, local first, then origin's: the branch origin/HEAD names, else
# main, else master.
default_branch_refs() {
	local dir="$1" name="" candidate ref
	name="$(git_in "$dir" symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null || true)"
	name="${name#origin/}"
	if [ -z "$name" ]; then
		for candidate in main master; do
			if git_in "$dir" rev-parse -q --verify "refs/heads/$candidate^{commit}" >/dev/null 2>&1 ||
				git_in "$dir" rev-parse -q --verify "refs/remotes/origin/$candidate^{commit}" >/dev/null 2>&1; then
				name="$candidate"
				break
			fi
		done
	fi
	[ -n "$name" ] || return 0
	for ref in "refs/heads/$name" "refs/remotes/origin/$name"; do
		if git_in "$dir" rev-parse -q --verify "$ref^{commit}" >/dev/null 2>&1; then
			printf '%s\n' "$ref"
		fi
	done
}

# Succeeds when REF holds every untracked, unignored file in the checkout
# at DIR with the same content and mode. Anything but a regular file
# (a symlink, a nested repository) does not count as held.
untracked_in_ref() {
	local dir="$1" ref="$2" path mode entry
	git_in "$dir" ls-files -z --others --exclude-standard >"$work/untracked" 2>/dev/null || return 1
	while IFS= read -r -d '' path <&4; do
		if [ ! -f "$dir/$path" ] || [ -L "$dir/$path" ]; then
			return 1
		fi
		mode=100644
		if [ -x "$dir/$path" ]; then
			mode=100755
		fi
		entry="$(git_in "$dir" --literal-pathspecs ls-tree "$ref" -- "$path" 2>/dev/null)" || return 1
		case "$entry" in
		"$mode blob $(git_in "$dir" hash-object -- "$path" 2>/dev/null)$tab"*) ;;
		*) return 1 ;;
		esac
	done 4<"$work/untracked"
}

# Succeeds when the default branch, local or on origin, already holds the
# whole diff of the linked worktree at DIR since their merge base:
# commits, staged and unstaged edits, and untracked files. Squash merges,
# rebases, and patches applied by hand all count. Every path the diff
# touches must read the same on that branch, so one changed there since
# keeps the worktree.
diff_merged() {
	local dir="$1" ref base overlap
	for ref in $(default_branch_refs "$dir"); do
		base="$(git_in "$dir" merge-base HEAD "$ref" 2>/dev/null)" || continue
		# Names stay one per line: git quotes any with a newline.
		git_in "$dir" diff --no-ext-diff --no-renames --name-only "$base" -- 2>/dev/null |
			LC_ALL=C sort >"$work/diff-ours" || continue
		git_in "$dir" diff --no-ext-diff --no-renames --name-only "$ref" -- 2>/dev/null |
			LC_ALL=C sort >"$work/diff-theirs" || continue
		overlap="$(LC_ALL=C comm -12 "$work/diff-ours" "$work/diff-theirs")" || continue
		[ -z "$overlap" ] || continue
		untracked_in_ref "$dir" "$ref" || continue
		return 0
	done
	return 1
}

# Sets checkout_risk to why deleting the checkout at DIR could lose work,
# or to "" when git holds all of it elsewhere. Also sets checkout_linked
# (1 for a linked worktree), checkout_common (its repository's git dir),
# and checkout_merged (1 when only diff_merged shows that nothing is lost,
# so removal needs --force).
assess_checkout() {
	local dir="$1" git_dir="" line="" status unique
	checkout_risk=""
	checkout_linked=0
	checkout_common=""
	checkout_merged=0
	# A linked worktree's metadata lives in its repository; check it for
	# use before git reads it.
	if [ -f "$dir/.git" ]; then
		read -r line <"$dir/.git" 2>/dev/null || true
		case "$line" in "gitdir: "*) git_dir="${line#gitdir: }" ;; esac
		case "$git_dir" in
		"" | /*) ;;
		*) git_dir="$dir/$git_dir" ;;
		esac
		case "$git_dir" in */worktrees/*) checkout_linked=1 ;; esac
		if [ -n "$git_dir" ] && [ -d "$git_dir" ] && ! is_idle "$git_dir"; then
			checkout_risk="git metadata used within $age"
			return
		fi
	fi
	if [ "$have_git" -ne 1 ]; then
		checkout_risk="git is not installed"
		return
	fi
	local rev_out
	if ! rev_out="$(git_in "$dir" rev-parse --path-format=absolute --git-dir --git-common-dir 2>/dev/null)"; then
		checkout_risk="not a readable git checkout"
		return
	fi
	git_dir="${rev_out%%"$nl"*}"
	checkout_common="${rev_out#*"$nl"}"
	if [ -z "$git_dir" ] || [ -z "$checkout_common" ] || [ "$rev_out" = "$git_dir" ]; then
		checkout_risk="not a readable git checkout"
		return
	fi
	if [ "$git_dir" != "$checkout_common" ]; then
		checkout_linked=1
	else
		checkout_linked=0
	fi
	# The checkout may be an unpacked tree whose config is not the owner's.
	if config_runs_commands "$checkout_common/config" || config_runs_commands "$git_dir/config.worktree"; then
		checkout_risk="repository config can run commands; not inspected"
		return
	fi
	# Submodules keep the checkout anyway, and status would run git in
	# them under their own config.
	if ! status="$(git_in "$dir" status --porcelain --untracked-files=normal --ignore-submodules=all 2>/dev/null)"; then
		checkout_risk="git status failed"
	elif [ "$checkout_linked" -eq 1 ]; then
		# Branches and stashes stay in the repository; only HEAD and
		# uncommitted changes can be lost, and neither is once the default
		# branch holds the worktree's whole diff.
		if has_submodules "$dir"; then
			checkout_risk="has submodules"
		elif [ -e "$git_dir/locked" ]; then
			checkout_risk="locked worktree"
		elif [ -n "$status" ]; then
			checkout_risk="uncommitted changes"
		elif [ -z "$(git_in "$dir" for-each-ref --count=1 --contains HEAD --format=x refs/heads refs/remotes refs/tags 2>/dev/null || true)" ]; then
			checkout_risk="HEAD is on no branch, tag, or remote"
		fi
		case "$checkout_risk" in
		"uncommitted changes" | "HEAD is on no branch, tag, or remote")
			if diff_merged "$dir"; then
				checkout_risk=""
				checkout_merged=1
			fi
			;;
		esac
	elif [ -n "$status" ]; then
		checkout_risk="uncommitted changes"
	elif has_submodules "$dir"; then
		checkout_risk="has submodules"
	elif git_in "$dir" rev-parse -q --verify refs/stash >/dev/null 2>&1; then
		checkout_risk="stashed changes"
	elif [ -n "$(find "$git_dir/worktrees" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null || true)" ]; then
		checkout_risk="other worktrees use its repository"
	elif ! unique="$(git_in "$dir" rev-list -n 1 HEAD --branches --not --remotes --tags 2>/dev/null)"; then
		checkout_risk="cannot list its commits"
	elif [ -n "$unique" ]; then
		checkout_risk="commits no remote or tag holds"
	fi
}

# What assess_cached has learned, one array entry per checkout.
forget_assessments() {
	assessed=()
	assessed_risk=()
	assessed_linked=()
	assessed_common=()
	assessed_merged=()
}

# assess_checkout, once per checkout per run.
assess_cached() {
	local i=0
	while [ "$i" -lt "${#assessed[@]}" ]; do
		if [ "${assessed[$i]}" = "$1" ]; then
			checkout_risk="${assessed_risk[$i]}"
			checkout_linked="${assessed_linked[$i]}"
			checkout_common="${assessed_common[$i]}"
			checkout_merged="${assessed_merged[$i]}"
			return 0
		fi
		i=$((i + 1))
	done
	assess_checkout "$1"
	assessed+=("$1")
	assessed_risk+=("$checkout_risk")
	assessed_linked+=("$checkout_linked")
	assessed_common+=("$checkout_common")
	assessed_merged+=("$checkout_merged")
}

# Succeeds when every ignored path in the checkout at DIR is build output
# or cache; otherwise sets ignored_keeper to the first one that is not.
ignored_regenerable() {
	local dir="$1" entry name
	ignored_keeper=""
	if ! git_in "$dir" status --porcelain=v1 -z --ignored=matching --untracked-files=normal >"$work/ignored" 2>/dev/null; then
		ignored_keeper="(git status failed)"
		return 1
	fi
	while IFS= read -r -d '' entry; do
		case "$entry" in '!! '*) ;; *) continue ;; esac
		entry="${entry#!! }"
		entry="${entry%/}"
		name="${entry##*/}"
		case "$name" in
		target | node_modules | __pycache__ | *.pyc | *.pyo | .pytest_cache | .mypy_cache | .ruff_cache | \
			.hypothesis | .tox | .nox | .venv | venv | *.egg-info | .eggs | .direnv | result | result-* | \
			.gradle | .next | .turbo | .parcel-cache | .DS_Store | .coverage | htmlcov)
			continue
			;;
		esac
		if [ -f "$dir/$entry/CACHEDIR.TAG" ]; then
			continue
		fi
		ignored_keeper="$entry"
		return 1
	done <"$work/ignored"
}

is_contained() {
	grep -Fxq -- "$1" "$contained"
}

# Succeeds when deleting PATH would delete a checkout holding work; sets
# blocker to that checkout and blocker_risk to why.
blocks_work() {
	local c
	[ -s "$contained" ] || return 1
	while IFS= read -r c <&4; do
		assess_cached "$c"
		if [ -n "$checkout_risk" ]; then
			blocker="$c"
			blocker_risk="$checkout_risk"
			return 0
		fi
	done 4< <(P="$1/" awk 'BEGIN { p = ENVIRON["P"] } index($0 "/", p) == 1' "$contained")
	return 1
}

# --- Planning paths ---

# Plans PATH when it is plannable. When deleting it would take a checkout
# holding work with it, plans the rest of PATH around that checkout.
plan_path() {
	local label="$1" path="$2" child
	plannable "$path" || return 0
	if ! blocks_work "$path"; then
		add path "$label" "$path"
		return 0
	fi
	if [ "$blocker" = "$path" ]; then
		note "$blocker" "$blocker_risk"
		return 0
	fi
	while IFS= read -r -d '' child; do
		safe_path "$child" || continue
		plan_path "$label" "$child"
	done < <(children "$path")
}

# Plans each NUL-separated path that COMMAND... prints, as LABEL, after
# checking them all for idleness in parallel.
plan_each() {
	local label="$1" list entry
	shift
	list="$(mktemp "$work/list.XXXXXX")"
	# A tree find cannot fully read lists what it can; that is not fatal.
	"$@" >"$list" || true
	prefetch_plannable <"$list"
	while IFS= read -r -d '' entry; do
		safe_path "$entry" || continue
		plan_path "$label" "$entry"
	done <"$list"
}

# Plans each idle entry directly inside DIR.
plan_entries() {
	local label="$1" dir="$2"
	[ -d "$dir" ] && [ ! -L "$dir" ] || return 0
	plan_each "$label" children "$dir"
}

# --- Discovery ---

# Walks each directory argument, unless it is a mount point, with the
# find expression in discover_expr, skipping the directory itself.
discover_below() {
	local dir
	for dir; do
		on_parent_fs "$dir" || continue
		find "$dir" -mindepth 1 -xdev "${discover_expr[@]}" 2>/dev/null || true
	done
}

# Prints, NUL-separated, every CACHEDIR.TAG, .git, rust-toolchain file,
# .cargo-lock, deps dir, direnv layout dir, and result* symlink under the
# search and temp roots.
# Trees that cannot hold projects are pruned. One find covers the top two
# levels of every root; the directories it reaches at the second level
# (each project under ~/src) are then walked in parallel.
discover() {
	local root dir walker discover_expr skip prune=(
		-name node_modules -o
		-name .fingerprint -o -name incremental -o
		-name .Trashes -o -name ".Trash-$uid" -o -path "$home/.Trash" -o -path "$data_home/Trash" -o
		-path "$home/Library" -o
		-path "$home/Pictures" -o -path "$home/Music" -o -path "$home/Movies" -o
		-path "$cache_home" -o -path "$cargo_home" -o -path "$rustup_home" -o
		-path "$home/.npm" -o -path "$home/.nix-defexpr"
	)
	skip=(\( \( -name .git -o -name .direnv -o -name deps \) -type d -prune \) -o \( \( "${prune[@]}" \) -prune \))
	discover_expr=(
		\( \( -name .git -o -name .direnv -o -name deps \) -type d -print0 -prune \) -o
		\( \( "${prune[@]}" \) -prune \) -o
		\( -type f \( -name CACHEDIR.TAG -o -name .git -o -name .cargo-lock -o -name rust-toolchain -o -name rust-toolchain.toml \) -print0 \) -o
		\( -type l \( -name result -o -name 'result-*' \) -print0 \)
	)
	walker="$(declare -p discover_expr gnu_stat)
$(declare -f discover_below on_parent_fs)
discover_below \"\$@\""
	find "${search_roots[@]}" ${temp_roots[@]+"${temp_roots[@]}"} -xdev -maxdepth 2 \
		"${discover_expr[@]}" 2>/dev/null || true
	for root in "${search_roots[@]}" ${temp_roots[@]+"${temp_roots[@]}"}; do
		while IFS= read -r -d '' dir; do
			[ "$dir" != "$root" ] || continue
			case "${dir#"${root%/}"/}" in */*) printf '%s\0' "$dir" ;; esac
		done < <(find "$root" -xdev -maxdepth 2 "${skip[@]}" -o \( -type d -print0 \) 2>/dev/null || true)
	done | parallel_runs 1 "$walker"
}

# Prints, NUL-separated, every .git in the cache roots, which discover
# prunes or, with --root, never reaches. One find walks them all: a
# parallel walk per entry took five times as long on a loaded Mac.
discover_cache_checkouts() {
	local root roots=()
	while IFS= read -r root; do
		roots+=("$root")
	done < <(cache_roots)
	find -H "${roots[@]}" -xdev -name .git \( -type d -o -type f \) -print0 -prune 2>/dev/null || true
}

# File name pattern of the 16-digit hash cargo ends unit names with.
readonly hex='[0-9a-f]'
readonly unit_hash="$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex$hex"

# Succeeds when DIR is a cargo profile dir (target/debug): it holds build/
# beside cargo's lock or beside a deps/ with rustc output. Names alone
# prove nothing; projects have source dirs called deps and incremental.
is_cargo_profile() {
	[ -d "$1/build" ] && [ ! -e "$1/Cargo.toml" ] || return 1
	[ ! -f "$1/.cargo-lock" ] || return 0
	[ -n "$(find "$1/deps" -maxdepth 1 -type f \( -name "*-$unit_hash.*.rcgu.o" -o -name "lib*-$unit_hash.rlib" -o -name "lib*-$unit_hash.rmeta" \) -print -quit 2>/dev/null)" ]
}

# Splits discoveries into cargo target dirs (cargo's tag plus
# .rustc_info.json; vendored crates and CARGO_HOME carry only the tag),
# cargo profile dirs, other tagged caches, git checkouts, direnv layout
# dirs, nix out-links, and toolchain pins.
classify_discoveries() {
	local path dir list tag_line
	for list in rust-targets cargo-profiles build-caches checkouts direnvs outlinks pins; do
		: >"$work/$list.unsorted"
	done
	while IFS= read -r -d '' path; do
		safe_path "$path" || continue
		dir="${path%/*}"
		case "$path" in
		*/CACHEDIR.TAG)
			tag_line=""
			IFS= read -r tag_line <"$path" 2>/dev/null || true
			case "$tag_line" in
			"Signature: 8a477f597d28d172789f06886806bc55"*) ;;
			*) continue ;;
			esac
			if grep -q 'created by cargo' "$path" 2>/dev/null; then
				if [ -f "$dir/.rustc_info.json" ]; then
					printf '%s\n' "$dir" >>"$work/rust-targets.unsorted"
				fi
			elif [ ! -e "$dir/pyvenv.cfg" ]; then
				# uv tags virtualenvs; those are environments, not caches.
				printf '%s\n' "$dir" >>"$work/build-caches.unsorted"
			fi
			;;
		*/.git) printf '%s\n' "$dir" >>"$work/checkouts.unsorted" ;;
		*/.direnv) printf '%s\n' "$path" >>"$work/direnvs.unsorted" ;;
		*/deps | */.cargo-lock)
			if is_cargo_profile "$dir"; then
				printf '%s\n' "$dir" >>"$work/cargo-profiles.unsorted"
			fi
			;;
		*/result | */result-*)
			case "$(readlink -- "$path" 2>/dev/null || true)" in
			/nix/store/*) printf '%s\n' "$path" >>"$work/outlinks.unsorted" ;;
			esac
			;;
		*) printf '%s\n' "$path" >>"$work/pins.unsorted" ;;
		esac
	done
	for list in rust-targets cargo-profiles build-caches checkouts direnvs outlinks pins; do
		LC_ALL=C sort -u "$work/$list.unsorted" >"$work/$list"
	done
}

# Collects the checkouts inside directories this run may delete whole:
# build output, temp directories, caches, and omp task copies.
find_contained_checkouts() {
	{
		cat "$work/rust-targets" "$work/cargo-profiles" "$work/build-caches"
		printf '%s\n' "$home/.omp/wt" ${temp_roots[@]+"${temp_roots[@]}"}
		cache_roots
	} >"$work/containers"
	awk '
		NR == FNR { container[$0] = 1; next }
		{ p = $0; while (sub(/\/[^\/]*$/, "", p) && p != "") if (p in container) { print; next } }
	' "$work/containers" "$work/checkouts" >"$contained"
}

# --- Planners, in the order build_plan runs them ---

# Prints, NUL-separated, the entries of each target dir not already
# planned whole: the paths plan_rust_targets checks one by one.
busy_target_entries() {
	local target
	while IFS= read -r target; do
		if ! under_planned "$target" && ! plannable "$target"; then
			children "$target"
		fi
	done <"$work/rust-targets"
}

# Plans an idle target dir whole; otherwise plans its idle profiles, task
# dirs, and loose files. Nested target dirs get their own pass.
# shellcheck disable=SC2094 # the loop and the nested check only read the list
plan_rust_targets() {
	local target entry
	prefetch_listed "$work/rust-targets"
	prefetch_plannable < <(busy_target_entries)
	while IFS= read -r target <&3; do
		if under_planned "$target"; then
			continue
		fi
		if plannable "$target" && ! blocks_work "$target"; then
			add path rust "$target"
			continue
		fi
		while IFS= read -r -d '' entry; do
			case "${entry##*/}" in CACHEDIR.TAG | .rustc_info.json) continue ;; esac
			safe_path "$entry" || continue
			if grep -Fxq -- "$entry" "$work/rust-targets"; then
				continue
			fi
			plan_path rust "$entry"
		done < <(children "$target")
	done 3<"$work/rust-targets"
}

# Prints, NUL-separated, the parts of cargo profile dir PROFILE that no
# build has written for AGE and that no other crate builds against:
#   - incremental sessions, which rustc replaces whenever it compiles the
#     crate, so an idle one belongs to a crate or feature set not built
#   - test, example, and binary executables, which cargo links again when
#     one is missing
#   - rustc's object files. Relinking gives them new names and leaves the
#     old ones behind; debuggers read the current ones on macOS.
# Libraries stay: builds read them without leaving a trace on macOS, and
# losing one rebuilds every crate above it. Fails when it cannot read
# PROFILE, as when a build changes it meanwhile.
stale_units() {
	local profile="$1" unit
	local -A fresh=()
	local used=(-newermm "$cutoff" -o -newercm "$cutoff" -o \( ! -type d -neweram "$reads_after")
	if [ -n "$reads_before" ]; then
		used+=(! -neweram "$reads_before")
	fi
	used+=(\))
	if [ -d "$profile/incremental" ] && [ ! -L "$profile/incremental" ]; then
		find "$profile/incremental" -mindepth 1 -xdev \( "${used[@]}" \) -print >"$work/fresh-paths" 2>/dev/null || return 1
		while IFS= read -r unit; do
			fresh[$unit]=1
		done < <(P="$profile/incremental/" awk '
			BEGIN { p = ENVIRON["P"] }
			index($0, p) == 1 {
				unit = substr($0, length(p) + 1)
				sub(/\/.*/, "", unit)
				if (!seen[unit]++) print unit
			}' "$work/fresh-paths")
		while IFS= read -r -d '' unit; do
			if [ -z "${fresh[${unit##*/}]+x}" ]; then
				printf '%s\0' "$unit"
			fi
		done < <(children "$profile/incremental" -type d)
	fi
	local outputs=(-type f \( -name '*.rcgu.o' -o -name "*-$unit_hash" \) ! \( "${used[@]}" \) -print0)
	for unit in deps examples; do
		if [ -d "$profile/$unit" ] && [ ! -L "$profile/$unit" ]; then
			find "$profile/$unit" -mindepth 1 -maxdepth 1 "${outputs[@]}" 2>/dev/null || return 1
		fi
	done
	# Cargo 1.100 keeps each unit in build/<package>/<hash>/out instead.
	find "$profile/build" -mindepth 4 -maxdepth 4 -xdev -path '*/out/*' "${outputs[@]}" 2>/dev/null || return 1
}

# Prints the KiB that deleting the NUL-separated paths in FILE frees.
# rustc hard-links objects between incremental/ and deps/, so a file
# counts once, and only when no link to it stays.
freed_kb() {
	local flag=-f format='%d:%i %l %b'
	if [ "$gnu_stat" -eq 1 ]; then
		flag=-c
		format='%d:%i %h %b'
	fi
	# shellcheck disable=SC2016 # the inner bash expands these
	xargs -0 "$BASH" -c 'flag="$1" format="$2"; shift 2
		find "$@" -xdev -type f -exec stat "$flag" "$format" {} +' _ "$flag" "$format" <"$1" 2>/dev/null |
		awk '
			{ links[$1] = $2; blocks[$1] = $3; seen[$1]++ }
			END { for (f in seen) if (seen[f] >= links[f]) sum += blocks[f]; printf "%d\n", sum / 2 }'
}

# Plans the cargo profiles plan_rust_targets left: whole when idle, which
# covers target dirs without a tag (cargo tags only those it creates),
# otherwise their stale units.
plan_cargo_profiles() {
	local profile kb
	prefetch_listed "$work/cargo-profiles"
	while IFS= read -r profile <&3; do
		if [ -n "${planned_dirs[$profile]+x}" ] || under_planned "$profile"; then
			continue
		fi
		if plannable "$profile"; then
			plan_path rust "$profile"
			continue
		fi
		[ -O "$profile" ] && [ ! -L "$profile" ] || continue
		if in_use "$profile"; then
			note "$profile" "open in a process; its stale units were not checked"
			continue
		fi
		if ! stale_units "$profile" >"$work/units"; then
			note "$profile" "changed or unreadable while listing its stale units"
			continue
		fi
		[ -s "$work/units" ] || continue
		kb="$(freed_kb "$work/units")" || continue
		if [ "$kb" -gt 0 ]; then
			add units rust "$profile" "$kb"
		fi
	done 3<"$work/cargo-profiles"
}

plan_build_caches() {
	local dir
	prefetch_listed "$work/build-caches"
	while IFS= read -r dir <&3; do
		plan_path build-cache "$dir"
	done 3<"$work/build-caches"
}

# Nix keeps one eval cache per flake revision, so idle ones go even while
# the directory stays busy.
plan_nix_cache() {
	local entry
	prefetch_plannable < <(
		children "$1"
		for entry in "$1"/eval-cache-v*; do
			if [ -d "$entry" ] && [ ! -L "$entry" ]; then
				children "$entry"
			fi
		done
	)
	while IFS= read -r -d '' entry; do
		safe_path "$entry" || continue
		if plannable "$entry"; then
			add path cache "$entry"
		elif [ -d "$entry" ] && [ ! -L "$entry" ]; then
			case "${entry##*/}" in eval-cache-v*) plan_entries cache "$entry" ;; esac
		fi
	done < <(children "$1")
}

# Prints, NUL-separated, the plain app caches in cache root DIR: not
# system state, not installs or models that tools do not fetch again on
# demand, and not nix, which plan_nix_cache handles.
cache_root_entries() {
	local entry
	while IFS= read -r -d '' entry; do
		case "${entry##*/}" in
		com.apple.* | CloudKit | FamilyCircle | GeoServices | PassKit | Metadata | familycircled) ;;
		ms-playwright* | puppeteer | Cypress | huggingface | torch | whisper | lm-studio | llama.cpp | gpt4all | codex-runtimes | pypoetry) ;;
		nix) ;;
		*) printf '%s\0' "$entry" ;;
		esac
	done < <(children "$1")
}

plan_cache_root() {
	[ -d "$1" ] || return 0
	if [ -e "$1/nix" ]; then
		plan_nix_cache "$1/nix"
	fi
	plan_each cache cache_root_entries "$1"
}

# Prints, NUL-separated, the caches of Chromium and Electron profiles
# under DIR. Those apps keep caches beside profile data, so only
# Chromium's own markers make a directory a profile: a Local State file
# (the user data dir), or a Preferences file beside a Network Persistent
# State file, which newer versions keep in Network/. A bare Preferences
# file is too common a name. Only children with Chromium's cache names
# go. GPU and shader caches stay: they are small (about 30M in total on
# a typical Mac), and recompiling them costs more than they free.
chromium_cache_entries() {
	local marker profile name
	local -A seen=()
	while IFS= read -r -d '' marker; do
		profile="${marker%/*}"
		case "${marker##*/}" in
		"Network Persistent State")
			case "$profile" in */Network) profile="${profile%/*}" ;; esac
			[ "$profile" != "$1" ] && [ -f "$profile/Preferences" ] || continue
			;;
		esac
		[ -z "${seen[$profile]+x}" ] || continue
		seen[$profile]=1
		for name in Cache "Code Cache" component_crx_cache extensions_crx_cache; do
			if [ -d "$profile/$name" ] && [ ! -L "$profile/$name" ]; then
				printf '%s\0' "$profile/$name"
			fi
		done
		name="$profile/Service Worker"
		if [ -d "$name/CacheStorage" ] && [ ! -L "$name" ] && [ ! -L "$name/CacheStorage" ]; then
			printf '%s\0' "$name/CacheStorage"
		fi
	done < <(find "$1" -mindepth 2 -maxdepth 5 -xdev -type f \( -name "Local State" -o -name "Network Persistent State" \) -print0 2>/dev/null)
}

plan_chromium_caches() {
	[ -d "$1" ] && [ ! -L "$1" ] || return 0
	plan_each cache chromium_cache_entries "$1"
}

# Prints the package caches that plan_package_caches deletes whole.
package_caches() {
	local gopath="${GOPATH:-$home/go}"
	printf '%s\n' "$home/.npm/_cacache" "$home/.npm/_npx" "$home/.npm/_logs" \
		"$home/.bun/install/cache" "$home/.yarn/berry/cache" \
		"${GOMODCACHE:-${gopath%%:*}/pkg/mod}"
}

# Prints the directories whose entries the cache, package-cache, and
# Xcode planners delete whole, or that they delete whole themselves.
cache_roots() {
	if [ "$os" = Darwin ]; then
		printf '%s\n' "$home/Library/Caches"
	fi
	printf '%s\n' "$cache_home" "$home/Library/Developer/Xcode/DerivedData" \
		"$rustup_home/downloads" "$rustup_home/tmp"
	package_caches
}

# Prints, NUL-separated, the pnpm stores nothing links into. Each pnpm
# major version keeps its own store and never cleans an older one's.
# Projects hold clones or hard links of its files, which outlive it, but
# newer versions also symlink installs into <store>/links.
pnpm_stores() {
	local store
	for store in "$home/Library/pnpm/store"/v* "$data_home/pnpm/store"/v*; do
		if [ -d "$store/files" ] && [ ! -e "$store/links" ]; then
			printf '%s\0' "$store"
		fi
	done
}

plan_package_caches() {
	local unit
	local existing=()
	while IFS= read -r unit <&3; do
		if [ -e "$unit" ]; then
			existing+=("$unit")
		fi
	done 3< <(package_caches)
	if [ "${#existing[@]}" -gt 0 ]; then
		prefetch_plannable < <(printf '%s\0' "${existing[@]}")
		for unit in "${existing[@]}"; do
			plan_path cache "$unit"
		done
	fi
	plan_entries cache "$rustup_home/downloads"
	plan_entries cache "$rustup_home/tmp"
	plan_each cache pnpm_stores
	# Cargo's sources and git checkouts stay: cargo cleans them by its own
	# record of use, and builds read them without leaving a trace on macOS.
}

# Prints, NUL-separated, our own entries in the temp roots. Dot-entries
# and Apple's per-daemon dirs belong to running services.
# SoftwareUpdateCore keeps macOS update state in /var/tmp, which survives
# reboots.
temp_entries() {
	local dir entry
	for dir in ${temp_roots[@]+"${temp_roots[@]}"}; do
		while IFS= read -r -d '' entry; do
			case "${entry##*/}" in
			.* | com.apple.* | TemporaryItems | SoftwareUpdateCore) ;;
			*) printf '%s\0' "$entry" ;;
			esac
		done < <(children "$dir" -user "$uid")
	done
}

# Succeeds unless the owner file names a process that has exited or whose
# pid now belongs to a process started at another time. Unknown counts as
# alive.
omp_owner_alive() {
	local json pid token started
	[ "$have_ps" -eq 1 ] || return 0
	json="$(cat "$1" 2>/dev/null)" || return 0
	pid="$(printf '%s\n' "$json" | sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p')"
	[ -n "$pid" ] || return 0
	started="$(ps -o lstart= -p "$pid" 2>/dev/null || true)"
	[ -n "$started" ] || return 1
	token="$(printf '%s\n' "$json" | sed -n 's/.*"startToken"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
	[ -n "$token" ] || return 0
	[ "$(squeeze "$started")" = "$(squeeze "$token")" ]
}

# omp keeps each isolated task's copy in ~/.omp/wt/<id>, with the owning
# process recorded beside it. A copy whose owner has exited is an orphan.
plan_omp_isolation() {
	local dir orphans=()
	for dir in "$home"/.omp/wt/*; do
		[ -d "$dir" ] && [ ! -L "$dir" ] && [ -f "$dir/.omp-isolation-owner.json" ] || continue
		safe_path "$dir" || continue
		if ! omp_owner_alive "$dir/.omp-isolation-owner.json"; then
			orphans+=("$dir")
		fi
	done
	[ ${#orphans[@]} -gt 0 ] || return 0
	prefetch_plannable < <(printf '%s\0' "${orphans[@]}")
	for dir in "${orphans[@]}"; do
		plannable "$dir" || continue
		if blocks_work "$dir"; then
			note "$blocker" "$blocker_risk (orphaned omp task copy)"
			continue
		fi
		add path agent "$dir"
	done
}

# Prints, NUL-separated, the checkouts with a .git file that no planned or
# deletable directory holds: the candidates of plan_worktrees.
worktree_candidates() {
	local dir
	while IFS= read -r dir; do
		[ -f "$dir/.git" ] || continue
		if ! is_contained "$dir" && ! under_planned "$dir"; then
			printf '%s\0' "$dir"
		fi
	done <"$work/checkouts"
}

# Runs read-only worktree assessment on each path argument inside its own
# scratch dir so parallel workers never collide on temp files.
probe_worktrees() {
	local dir orig_work="$work"
	work="$orig_work/wt.$$"
	mkdir -p "$work"
	for dir; do
		assess_checkout "$dir"
		if [ "$checkout_linked" -eq 1 ] && [ -z "$checkout_risk" ] && ! ignored_regenerable "$dir"; then
			checkout_risk="ignored $ignored_keeper may not be regenerable"
		fi
		# Prefix optional fields with x so IFS=tab never collapses empty ones.
		printf '%s\t%s\t%s\tx%s\tx%s\n' \
			"$dir" "$checkout_linked" "$checkout_merged" "$checkout_common" "$checkout_risk"
	done
	work="$orig_work"
}

# Plans removal of idle linked worktrees that hold nothing beyond what
# their repository keeps and regenerable build output.
plan_worktrees() {
	local dir probe wt_dir wt_linked wt_merged wt_common wt_risk i found
	local wt_dirs=()
	local wt_res_dirs=() wt_res_linked=() wt_res_merged=() wt_res_common=() wt_res_risk=()
	worktree_candidates >"$work/worktree-candidates"
	prefetch_plannable <"$work/worktree-candidates"
	while IFS= read -r -d '' dir <&3; do
		if under_planned "$dir" || ! plannable "$dir"; then
			continue
		fi
		wt_dirs+=("$dir")
	done 3<"$work/worktree-candidates"
	[ "${#wt_dirs[@]}" -gt 0 ] || return 0
	if [ "${#wt_dirs[@]}" -gt 1 ]; then
		probe="$(declare -p work nl tab age have_git command_keys cutoff reads_after reads_before)
$(declare -f probe_worktrees assess_checkout is_idle git_in config_runs_commands has_submodules default_branch_refs untracked_in_ref diff_merged ignored_regenerable)
probe_worktrees \"\$@\""
		while IFS="$tab" read -r wt_dir wt_linked wt_merged wt_common wt_risk; do
			wt_res_dirs+=("$wt_dir")
			wt_res_linked+=("$wt_linked")
			wt_res_merged+=("$wt_merged")
			wt_res_common+=("${wt_common#x}")
			wt_res_risk+=("${wt_risk#x}")
		done < <(printf '%s\0' "${wt_dirs[@]}" | parallel_runs 1 "$probe")
	fi
	for dir in "${wt_dirs[@]}"; do
		found=0
		i=0
		while [ "$i" -lt "${#wt_res_dirs[@]}" ]; do
			if [ "${wt_res_dirs[$i]}" = "$dir" ]; then
				checkout_linked="${wt_res_linked[$i]}"
				checkout_merged="${wt_res_merged[$i]}"
				checkout_common="${wt_res_common[$i]}"
				checkout_risk="${wt_res_risk[$i]}"
				found=1
				break
			fi
			i=$((i + 1))
		done
		if [ "$found" -eq 0 ]; then
			assess_cached "$dir"
			if [ "$checkout_linked" -eq 1 ] && [ -z "$checkout_risk" ] && ! ignored_regenerable "$dir"; then
				checkout_risk="ignored $ignored_keeper may not be regenerable"
			fi
		fi
		[ "$checkout_linked" -eq 1 ] || continue
		if [ -n "$checkout_risk" ]; then
			note "$dir" "$checkout_risk"
			continue
		fi
		if [ "$checkout_merged" -eq 1 ]; then
			add merged-worktree worktree "$dir" "$checkout_common"
		else
			add worktree worktree "$dir" "$checkout_common"
		fi
	done
}

# Plans `git worktree prune` for repositories whose worktree entries point
# at directories gone for AGE, or that will once planned deletions run.
# Prune cannot spare one entry, so a gone worktree whose detached HEAD no
# ref holds keeps all of its repository's entries.
plan_worktree_prunes() {
	local dir repo line id wt_head count held
	: >"$work/prune-repos.unsorted"
	: >"$work/affected-repos"
	[ "$have_git" -eq 1 ] || return 0
	while IFS= read -r dir <&3; do
		if [ -d "$dir/.git/worktrees" ]; then
			printf '%s\n' "$dir/.git" >>"$work/prune-repos.unsorted"
		fi
	done 3<"$work/checkouts"
	while IFS= read -r dir <&3; do
		[ -f "$dir/.git" ] || continue
		under_planned "$dir" || continue
		assess_cached "$dir"
		if [ "$checkout_linked" -eq 1 ] && [ -z "$checkout_risk" ]; then
			printf '%s\n' "$checkout_common" >>"$work/prune-repos.unsorted"
			printf '%s\n' "$checkout_common" >>"$work/affected-repos"
		fi
	done 3<"$contained"
	LC_ALL=C sort -u "$work/prune-repos.unsorted" >"$work/prune-repos"
	while IFS= read -r repo <&3; do
		safe_path "$repo" || continue
		if config_runs_commands "$repo/config"; then
			note "$repo" "repository config can run commands; not inspected"
			continue
		fi
		if ! git_repo "$repo" worktree prune -n -v --expire="$git_expire" >"$work/prune-preview" 2>&1; then
			note "$repo" "git worktree prune --dry-run failed"
			continue
		fi
		count=0
		held=""
		while IFS= read -r line; do
			case "$line" in "Removing worktrees/"*) ;; *) continue ;; esac
			id="${line#Removing worktrees/}"
			id="${id%%:*}"
			count=$((count + 1))
			wt_head=""
			read -r wt_head <"$repo/worktrees/$id/HEAD" 2>/dev/null || true
			case "$wt_head" in
			"ref: "*) ;;
			*)
				if [ -z "$wt_head" ] || [ -z "$(git_repo "$repo" for-each-ref --count=1 --contains "$wt_head" --format=x refs/heads refs/remotes refs/tags 2>/dev/null || true)" ]; then
					held="$id"
				fi
				;;
			esac
		done <"$work/prune-preview"
		if [ -n "$held" ]; then
			note "$repo" "gone worktree $held holds commits no ref has; not pruning"
		elif [ "$count" -gt 0 ] || grep -Fxq -- "$repo" "$work/affected-repos"; then
			add prune worktree "$repo" "$count"
		fi
	done 3<"$work/prune-repos"
}

# Succeeds when LINK is a symlink that was not created or changed within
# AGE.
link_older() {
	[ -n "$(find "$1" -maxdepth 0 -type l ! -newermm "$cutoff" ! -newercm "$cutoff" -print 2>/dev/null)" ]
}

# link_older, for a symlink we own.
link_idle() {
	[ -n "$(find "$1" -maxdepth 0 -type l -user "$uid" ! -newermm "$cutoff" ! -newercm "$cutoff" -print 2>/dev/null)" ]
}

# Nix out-links (result, result-*) and direnv layout dirs are GC roots.
# Idle ones go so that `nix-store --gc` can collect what they held. A
# dev shell stays while any process works in its project: a shell that
# loaded it days ago still runs its tools.
plan_nix_roots() {
	local path
	local idle_direnvs=()
	while IFS= read -r path <&3; do
		if link_idle "$path" && ! in_use "$path"; then
			add link nix "$path"
		fi
	done 3<"$work/outlinks"
	while IFS= read -r path <&3; do
		if ! in_use "${path%/.direnv}"; then
			idle_direnvs+=("$path")
		fi
	done 3<"$work/direnvs"
	if [ "${#idle_direnvs[@]}" -gt 0 ]; then
		prefetch_plannable < <(printf '%s\0' "${idle_direnvs[@]}")
		for path in "${idle_direnvs[@]}"; do
			plan_path nix "$path"
		done
	fi
}

# Prints, space-separated, the generations of PROFILE past the newest
# $keep_generations (the README's policy) that are older than AGE, never
# the current one.
old_generations() {
	local profile="$1" current link number rank=0
	current="$(readlink -- "$profile" 2>/dev/null || true)"
	current="${current##*/}"
	for link in "$profile"-*-link; do
		[ -L "$link" ] || continue
		number="${link##*/}"
		number="${number#"${profile##*/}"-}"
		number="${number%-link}"
		case "$number" in '' | *[!0-9]*) continue ;; esac
		printf '%s\t%s\n' "$number" "$link"
	done | LC_ALL=C sort -t "$tab" -k1,1nr | while IFS="$tab" read -r number link; do
		rank=$((rank + 1))
		if [ "$rank" -gt "$keep_generations" ] && [ "${link##*/}" != "$current" ] && link_older "$link"; then
			printf '%s\n' "$number"
		fi
	done | LC_ALL=C sort -n | awk '{ printf "%s%s", sep, $0; sep = " " } END { if (NR) print "" }'
}

# nix-env deletes our profiles' old generations; root's get a note.
plan_nix_generations() {
	local dir profile old
	command -v nix-env >/dev/null 2>&1 || return 0
	for dir in "${XDG_STATE_HOME:-$home/.local/state}/nix/profiles" "/nix/var/nix/profiles/per-user/$(id -un)" /nix/var/nix/profiles; do
		[ -d "$dir" ] || continue
		for profile in "$dir"/*; do
			[ -L "$profile" ] || continue
			case "$profile" in *-link) continue ;; esac
			safe_path "$profile" || continue
			old="$(old_generations "$profile")"
			[ -n "$old" ] || continue
			if [ -n "$(find "$profile" -maxdepth 0 -user "$uid" -print 2>/dev/null)" ]; then
				add generations nix "$profile" "$old"
			else
				note "$profile" "generations $old are idle; as root: nix-env --profile $profile --delete-generations $old"
			fi
		done
	done
}

# Prints the toolchain a rust-toolchain file selects, if it names one.
pin_channel() {
	awk '
		/^[[:space:]]*channel[[:space:]]*=/ {
			line = $0
			sub(/^[^=]*=[[:space:]]*["\047]/, "", line)
			sub(/["\047].*$/, "", line)
			print line
			found = 1
			exit
		}
		NF && first == "" { first = $1 }
		# Legacy rust-toolchain files may hold just the name.
		END { if (!found && first != "" && first !~ /[=\[]/) print first }
	' "$1" 2>/dev/null || true
}

# Succeeds for channels that name one release: 1.85, 1.85.0, or a dated
# beta or nightly.
versioned_channel() {
	case "$1" in
	nightly-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] | beta-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]) return 0 ;;
	*[!0-9.]* | .* | *. | *..*) return 1 ;;
	*.*) return 0 ;;
	esac
	return 1
}

# Succeeds when the search covered all of HOME.
searched_home() {
	local root
	for root in "${search_roots[@]}"; do
		case "$root" in
		/) return 0 ;;
		"$home") return 0 ;;
		esac
		case "$home/" in "$root"/*) return 0 ;; esac
	done
	return 1
}

# cargo-dylint builds one driver per toolchain it lints with, and builds
# it again on its next run. Each driver keeps its toolchain installed,
# so idle ones go first and free their toolchains in the same run.
plan_dylint_drivers() {
	[ -d "$dylint_drivers" ] && [ ! -L "$dylint_drivers" ] || return 0
	plan_each toolchain children "$dylint_drivers" -type d
}

# Uninstalls idle versioned toolchains (1.85.0, nightly-2026-04-15, ...)
# that no default, override, rust-toolchain file, or dylint driver
# selects, and notes what selects the rest. Undated channels (stable,
# beta, nightly) stay, since `cargo +nightly` uses them without a pin.
# Pins are known only when the search covered HOME, and pins and dylint
# drivers this run deletes do not count.
plan_rustup_toolchains() {
	local host pin channel dir name selector
	command -v rustup >/dev/null 2>&1 || return 0
	[ -d "$rustup_home/toolchains" ] || return 0
	if ! searched_home; then
		note "$rustup_home/toolchains" "not pruned: rust-toolchain pins are only known when searching $home"
		return 0
	fi
	host="$(cd / && RUSTUP_AUTO_INSTALL=0 rustup show 2>/dev/null | sed -n 's/^Default host: //p' || true)"
	[ -n "$host" ] || return 0
	# One line per selection: toolchain, rank, and selector. The note
	# names the lowest-ranked selector, then the smallest path.
	{
		(cd / && RUSTUP_AUTO_INSTALL=0 rustup default 2>/dev/null | awk '{ print $1 "\t1\tthe rustup default" }') || true
		(cd / && rustup override list 2>/dev/null | awk '/^\// { t = $NF; sub(/[ \t]+[^ \t]+$/, ""); print t "\t2\tthe rustup override for " $0 }') || true
		for dir in "$dylint_drivers"/*; do
			[ -z "${planned_dirs[$dir]+x}" ] || continue
			if [ -d "$dir" ]; then
				printf '%s\t3\tthe dylint driver %s\n' "${dir##*/}" "$dir"
			fi
		done
		while IFS= read -r pin <&3; do
			if under_planned "$pin"; then
				continue
			fi
			channel="$(pin_channel "$pin")"
			case "$channel" in
			"") ;;
			*-"$host") printf '%s\t4\t%s\n' "$channel" "$pin" ;;
			*) printf '%s\t4\t%s\n' "$channel-$host" "$pin" ;;
			esac
		done 3<"$work/pins"
	} >"$work/selected-toolchains"
	local candidate_dirs=() candidate_names=() i
	for dir in "$rustup_home/toolchains"/*; do
		[ -d "$dir" ] && [ ! -L "$dir" ] || continue
		name="${dir##*/}"
		safe_path "$name" || continue
		case "$name" in *-"$host") ;; *) continue ;; esac
		versioned_channel "${name%-"$host"}" || continue
		selector="$(awk -F '\t' -v name="$name" '
			$1 != name { next }
			!n++ || $2 < rank || ($2 == rank && $3 < best) { rank = $2; best = $3 }
			END { if (n) print best (n > 1 ? " and " n - 1 " more" : "") }
		' "$work/selected-toolchains")"
		if [ -n "$selector" ]; then
			note "$dir" "selected by $selector"
		else
			candidate_dirs+=("$dir")
			candidate_names+=("$name")
		fi
	done
	if [ "${#candidate_dirs[@]}" -gt 0 ]; then
		prefetch_plannable < <(printf '%s\0' "${candidate_dirs[@]}")
		i=0
		while [ "$i" -lt "${#candidate_dirs[@]}" ]; do
			if plannable "${candidate_dirs[$i]}"; then
				add toolchain toolchain "${candidate_dirs[$i]}" "${candidate_names[$i]}"
			fi
			i=$((i + 1))
		done
	fi
}

# Cargo records when it last used each extracted crate source and git
# checkout. Both rebuild offline from the downloaded .crate files and git
# clones, so they follow AGE; downloads stay under cargo's own auto-GC,
# which waits months. `clean gc` still needs a nightly cargo, and
# RUSTUP_AUTO_INSTALL=0 keeps a missing nightly from being installed just
# to run it. It waits for the package cache lock while any cargo builds,
# so planning only checks that a nightly is installed.
cargo_gc() {
	(cd / && RUSTUP_AUTO_INSTALL=0 cargo +nightly -Zgc clean gc \
		--max-src-age="${age_minutes}minutes" --max-git-co-age="${age_minutes}minutes")
}

have_nightly() {
	command -v cargo >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1 &&
		(cd / && rustup toolchain list 2>/dev/null) | grep -q '^nightly-[a-z]'
}

# Other tools' garbage collectors; they run after every deletion above.
# Container runtimes lose only images and build cache: a stopped
# container's writable layer can hold state, and `until` would judge it
# by when it was created, not when it stopped.
plan_collectors() {
	local tool
	for tool in docker podman; do
		command -v "$tool" >/dev/null 2>&1 || continue
		if ! "$tool" info >/dev/null 2>&1; then
			note "$tool" "not reachable; skipped its prune"
			continue
		fi
		add images gc "$tool"
		if [ "$tool" = docker ]; then
			add buildcache gc docker
		fi
	done
	if have_nightly; then
		add cargo-gc gc cargo
	fi
	if command -v flatpak >/dev/null 2>&1; then
		add flatpak gc flatpak
	fi
	if [ "$os" = Darwin ] && xcrun --find simctl >/dev/null 2>&1; then
		add simctl gc simctl
	fi
	if command -v nix-store >/dev/null 2>&1; then
		add nix-gc gc nix-store
	fi
}

# Notes the disk images of container VMs that sat idle for AGE. They can
# hold volumes and containers, so only the owner can judge them, and a
# stopped VM's images are out of reach of the prunes above.
note_vm_disks() {
	local image
	for image in "$home/Library/Group Containers/HUAQ24HBR6.dev.orbstack/data/data.img.raw" \
		"$home/Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw" \
		"${COLIMA_HOME:-$home/.colima}/_lima/_disks"/*/datadisk; do
		if [ -f "$image" ] && is_idle "$image"; then
			note "$image" "$(human_kb "$(du -k -- "$image" | awk '{ print $1 }')") VM disk idle for $age; start the VM and rerun to prune its images, or delete the VM if you no longer use it"
		fi
	done
}

# --- Sizing and printing the plan ---

# Drops repeated entries and entries inside another planned directory:
# deleting the parent covers them.
dedupe_plan() {
	awk -F '\t' -v trees="$tree_methods" "$awk_trees"'
		NR == FNR { if ($1 in tree) planned[$3] = 1; next }
		seen[$1 "\t" $3]++ { next }
		{
			p = $3
			while (sub(/\/[^\/]*$/, "", p) && p != "")
				if (p in planned) next
			print
		}' "$plan" "$plan" >"$plan.deduped"
	mv "$plan.deduped" "$plan"
}

# awk function behind every size printout; sizes are in KiB.
readonly awk_human='
function human(kb,    i, unit) {
	split("K M G T", unit, " ")
	for (i = 1; kb >= 1024 && i < 4; i++) kb /= 1024
	return sprintf(i == 1 ? "%d%s" : "%.1f%s", kb, unit[i])
}'

human_kb() {
	awk -v kb="$1" "$awk_human"' BEGIN { print human(kb) }'
}

# Records sizes, measuring up to $parallel_jobs trees at a time; drops
# paths that occupy no blocks, since deleting them frees nothing. Rows of
# units carry their size. Links and commands free space only through a
# collector.
size_plan() {
	local method label path arg batch
	local tree_paths=()
	while IFS="$tab" read -r method label path arg; do
		if deletes_tree "$method"; then
			tree_paths+=("$path")
		fi
	done <"$plan"
	: >"$work/sizes"
	if [ "${#tree_paths[@]}" -gt 0 ]; then
		batch=$(((${#tree_paths[@]} + parallel_jobs - 1) / parallel_jobs))
		if [ "$batch" -gt 8 ]; then
			batch=8
		fi
		printf '%s\0' "${tree_paths[@]}" | parallel_runs "$batch" 'du -skx -- "$@" 2>/dev/null' >"$work/sizes"
	fi
	awk -F '\t' -v trees="$tree_methods" "$awk_trees"'
		FILENAME == ARGV[1] { kb[substr($0, index($0, "\t") + 1)] = $1; next }
		{
			size = ($1 in tree) ? kb[$3] + 0 : ($1 == "units" ? $4 : 0)
			if ($1 == "path" && size == 0) next
			print size "\t" $0
		}' "$work/sizes" "$plan" >"$work/sized"
}

readonly sections="rust build-cache cache tmp xcode agent worktree nix toolchain gc"

label_title() {
	case "$1" in
	rust) echo "Rust build artifacts" ;;
	build-cache) echo "Build caches" ;;
	cache) echo "Caches" ;;
	tmp) echo "Temporary files" ;;
	xcode) echo "Xcode DerivedData" ;;
	agent) echo "Orphaned omp task copies" ;;
	worktree) echo "Git worktrees" ;;
	nix) echo "Nix roots and generations" ;;
	toolchain) echo "Rust toolchains" ;;
	gc) echo "Garbage collectors" ;;
	esac
}

# Prints each section largest first. A parent with more than five planned
# paths shows its four largest and one line for the rest.
print_plan() {
	local label
	for label in $sections; do
		awk -F '\t' -v label="$label" '$3 == label' "$work/sized" | LC_ALL=C sort -t "$tab" -k1,1nr >"$work/section"
		[ -s "$work/section" ] || continue
		printf '%s\n' "$(label_title "$label")"
		awk -F '\t' -v age_m="$age_minutes" '
			function show(method, path, arg) {
				if (method == "worktree") return path " (git worktree remove)"
				if (method == "merged-worktree") return path " (git worktree remove --force: diff already in the default branch)"
				if (method == "prune") return path (arg > 0 ? ": prune " arg " stale worktree entries" : ": prune worktree entries after deletions")
				if (method == "units") return path " (stale units only)"
				if (method == "link") return path " (nix out-link)"
				if (method == "generations") return path ": delete generations " arg
				if (method == "toolchain") return "rustup toolchain uninstall " arg
				if (method == "images") return path " image prune --all --filter until=" age_m "m"
				if (method == "buildcache") return path " builder prune --filter until=" age_m "m"
				if (method == "flatpak") return "flatpak uninstall --user --unused"
				if (method == "simctl") return "xcrun simctl delete unavailable"
				if (method == "cargo-gc") return "cargo +nightly -Zgc clean gc --max-src-age=" age_m "minutes --max-git-co-age=" age_m "minutes"
				if (method == "nix-gc") return "nix-store --gc"
				return path
			}
			{ parent = $4; sub(/\/[^\/]*$/, "", parent) }
			NR == FNR { if ($2 == "path") count[parent]++; next }
			$2 == "path" && count[parent] > 5 && ++shown[parent] > 4 { rest[parent] += $1; next }
			{ print $1 "\t" show($2, $4, $5) }
			END { for (p in rest) print rest[p] "\t" p "/ (+" count[p] - 4 " more)" }
		' "$work/section" "$work/section" | LC_ALL=C sort -t "$tab" -k1,1nr |
			awk -F '\t' "$awk_human"' { printf "  %8s  %s\n", human($1), $2 }'
	done
}

print_notes() {
	[ -s "$notes" ] || return 0
	printf 'Kept or skipped\n'
	LC_ALL=C sort -u "$notes" | awk -F '\t' '{ printf "  %s: %s\n", $1, $2 }'
}

# --- Execution ---

delete_path() {
	if rm -rf "$rm_one_fs" -- "$1" 2>/dev/null; then
		return 0
	fi
	# Read-only trees (Go modules, copies of store paths) need write access.
	chmod -R u+w -- "$1" 2>/dev/null || true
	rm -rf "$rm_one_fs" -- "$1"
}

finished() {
	done_items=$((done_items + 1))
	deleted_kb=$((deleted_kb + $1))
}

failed() {
	warn "$*"
	failures=$((failures + 1))
}

# Succeeds when a planned row still qualifies; anything touched, opened,
# or changed in git while the plan waited for confirmation stays.
still_planned() {
	local method="$1" path="$2"
	case "$method" in
	path) still_idle "$path" ;;
	worktree | merged-worktree)
		still_idle "$path" || return 1
		assess_checkout "$path"
		# A clean row that now needs --force changed since planning.
		if [ -n "$checkout_risk" ] || { [ "$method" = worktree ] && [ "$checkout_merged" -eq 1 ]; } ||
			! ignored_regenerable "$path"; then
			printf 'kept (changed since planning): %s\n' "$path"
			return 1
		fi
		;;
	units)
		[ -d "$path" ] || return 1
		if in_use "$path"; then
			printf 'kept (in use since planning): %s\n' "$path"
			return 1
		fi
		;;
	toolchain)
		still_idle "$path" || return 1
		# Driver rows run first; one kept or rebuilt since keeps its toolchain.
		if [ -e "$dylint_drivers/${path##*/}" ]; then
			printf 'kept (its dylint driver stays): %s\n' "$path"
			return 1
		fi
		;;
	link)
		[ -L "$path" ] || return 1
		if ! link_idle "$path" || in_use "$path"; then
			printf 'kept (changed since planning): %s\n' "$path"
			return 1
		fi
		;;
	esac
}

# Succeeds when PATH still exists and nothing has used it since planning.
still_idle() {
	[ -e "$1" ] || return 1
	if ! plannable "$1"; then
		printf 'kept (used since planning): %s\n' "$1"
		return 1
	fi
}

# Lists PROFILE's stale units afresh, all before the first deletion:
# removing one hard link makes the others look changed.
delete_stale_units() {
	stale_units "$1" >"$work/units" || return 1
	[ -s "$work/units" ] || return 0
	xargs -0 rm -rf "$rm_one_fs" -- <"$work/units"
}

run_row() {
	local method="$1" path="$2" arg="$3"
	case "$method" in
	path) delete_path "$path" ;;
	units) delete_stale_units "$path" ;;
	link) rm -f -- "$path" ;;
	worktree) git_repo "$arg" worktree remove "$path" ;;
	merged-worktree) git_repo "$arg" worktree remove --force "$path" ;;
	toolchain) rustup toolchain uninstall "$arg" ;;
	prune)
		printf 'pruning worktree entries in %s\n' "$path"
		git_repo "$path" worktree prune -v --expire="$git_expire" 2>&1
		;;
	generations)
		# shellcheck disable=SC2086 # one argument per generation number
		nix-env --profile "$path" --delete-generations $arg
		;;
	images) "$path" image prune --all --force --filter "until=${age_minutes}m" ;;
	buildcache) "$path" builder prune --force --filter "until=${age_minutes}m" ;;
	flatpak) flatpak uninstall --user --unused -y ;;
	simctl) xcrun simctl delete unavailable ;;
	cargo-gc) cargo_gc ;;
	nix-gc) nix-store --gc ;;
	*) return 1 ;;
	esac
}

# Runs the planned rows whose method is one of the arguments.
run_rows() {
	local kb method label path arg
	while IFS="$tab" read -r kb method label path arg <&3; do
		case " $* " in *" $method "*) ;; *) continue ;; esac
		still_planned "$method" "$path" || continue
		if run_row "$method" "$path" "$arg"; then
			finished "$kb"
		else
			failed "$method failed: $path"
		fi
	done 3<"$work/sized"
}

# Deletions first; prunes then cover worktrees deleted with their
# directory, and collectors run last to reclaim what the deletions
# released.
execute_plan() {
	snapshot_open_paths
	reads_after="$plan_done"
	reads_before=""
	forget_assessments
	forget_verdicts
	run_rows path units worktree merged-worktree link toolchain
	run_rows prune
	run_rows generations
	run_rows images buildcache cargo-gc flatpak simctl
	run_rows nix-gc
}

# --- Utilities ---

die() {
	printf 'clean-stale: %s\n' "$*" >&2
	exit 2
}

warn() {
	printf 'warning: %s\n' "$*" >&2
}

section() {
	printf '\n==> %s\n' "$*"
}

# Parses N, Nh, or Nd (at most six digits) into minutes.
parse_age_minutes() {
	local value="$1" number factor=60
	case "$value" in
	*d)
		number="${value%d}"
		factor=1440
		;;
	*h) number="${value%h}" ;;
	*) number="$value" ;;
	esac
	case "$number" in
	'' | 0* | *[!0-9]* | ???????*) return 1 ;;
	esac
	printf '%s\n' "$((number * factor))"
}

canonical_dir() {
	(cd -P -- "$1" 2>/dev/null && pwd)
}

# Runs date(1) for epoch second $1 with the remaining options and format.
date_at() {
	local epoch="$1"
	shift
	if [ "$gnu_date" -eq 1 ]; then
		date -d "@$epoch" "$@"
	else
		date -r "$epoch" "$@"
	fi
}

current_epoch() {
	printf '%s\n' "${CLEAN_STALE_NOW:-$(date +%s)}"
}

set_mtime() {
	touch -d "$(date_at "$1" -u +%Y-%m-%dT%H:%M:%SZ)" "$2"
}

# Succeeds when PATH sits on its parent directory's filesystem, so it is
# no mount point.
on_parent_fs() {
	local devices lf=$'\n'
	if [ "$gnu_stat" -eq 1 ]; then
		devices="$(stat -c %d -- "$1" "${1%/*}" 2>/dev/null)" || return 1
	else
		devices="$(stat -f %d -- "$1" "${1%/*}" 2>/dev/null)" || return 1
	fi
	[ "${devices%%"$lf"*}" = "${devices#*"$lf"}" ]
}

squeeze() {
	printf '%s\n' "$1" | awk '{ $1 = $1; print }'
}

free_kb() {
	df -Pk "$home" | awk 'NR == 2 { print $4 }'
}

main "$@"
