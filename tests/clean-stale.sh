#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
script="$repo_root/bin/clean-stale.sh"
nl=$'\n'

fixture="$(mktemp -d)"
fixture="$(cd -P "$fixture" && pwd)"
busy_pids=()
cleanup() {
	local pid
	for pid in ${busy_pids[@]+"${busy_pids[@]}"}; do
		kill "$pid" 2>/dev/null || true
		wait "$pid" 2>/dev/null || true
	done
	chmod -R u+rwx "$fixture" 2>/dev/null || true
	rm -rf "$fixture"
}
trap cleanup EXIT

# Only these tools are visible, so no run can reach the real nix, docker,
# cargo, or rustup.
bin="$fixture/bin"
mkdir -p "$bin"
for tool in awk basename bash cat chmod comm date df du find getconf git grep head id ln lsof mkdir mkfifo mktemp mv ps readlink rm sed sleep sort stat touch tr uname xargs; do
	path="$(command -v "$tool" 2>/dev/null || true)"
	if [ -z "$path" ] && [ -x "/usr/sbin/$tool" ]; then
		path="/usr/sbin/$tool"
	fi
	if [ -n "$path" ]; then
		ln -s "$path" "$bin/$tool"
	fi
done
export PATH="$bin"

# Logging stand-ins for the tools whose collectors clean-stale runs.
calls="$fixture/calls"
: >"$calls"
bash_path="$(command -v bash)"
cat >"$bin/nix-store" <<EOF
#!$bash_path
printf 'nix-store %s\n' "\$*" >>"$calls"
EOF
cat >"$bin/nix-env" <<EOF
#!$bash_path
printf 'nix-env %s\n' "\$*" >>"$calls"
[ "\$1" = --profile ] && [ "\$3" = --delete-generations ] || exit 64
profile="\$2"
shift 3
for generation in "\$@"; do
	rm -f "\$profile-\$generation-link"
done
EOF
cat >"$bin/rustup" <<EOF
#!$bash_path
case "\$*" in
show) printf 'Default host: test-host\n' ;;
default) printf 'stable-test-host (default)\n' ;;
"override list") printf 'no overrides\n' ;;
"toolchain list")
	for dir in "\$HOME/.rustup/toolchains"/*; do
		printf '%s\n' "\${dir##*/}"
	done
	;;
"toolchain uninstall "*)
	printf 'rustup %s\n' "\$*" >>"$calls"
	rm -rf "\$HOME/.rustup/toolchains/\$3"
	;;
*) exit 64 ;;
esac
EOF
cat >"$bin/docker" <<EOF
#!$bash_path
[ "\$1" = info ] && exit 0
printf 'docker %s\n' "\$*" >>"$calls"
EOF
# Like the rustup proxy, a missing toolchain is installed unless
# RUSTUP_AUTO_INSTALL=0.
cat >"$bin/cargo" <<EOF
#!$bash_path
if [ "\$1" = +nightly ] && [ ! -d "\$HOME/.rustup/toolchains/nightly-test-host" ]; then
	[ "\${RUSTUP_AUTO_INSTALL:-1}" != 0 ] || exit 1
	printf 'rustup install nightly\n' >>"$calls"
fi
printf 'cargo %s\n' "\$*" >>"$calls"
EOF
chmod +x "$bin/nix-store" "$bin/nix-env" "$bin/rustup" "$bin/docker" "$bin/cargo"

export HOME="$fixture/home"
tmp="$fixture/tmp"
mkdir -p "$HOME" "$tmp"
unset XDG_CACHE_HOME XDG_CONFIG_HOME XDG_STATE_HOME CARGO_HOME RUSTUP_HOME GOPATH GOMODCACHE
export XDG_DATA_HOME="$HOME/data"
export CLEAN_STALE_TEMP_ROOTS="$tmp"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com

if date --version >/dev/null 2>&1; then
	stamp() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }
else
	stamp() { date -u -r "$1" +%Y-%m-%dT%H:%M:%SZ; }
fi
# Four days from now, everything created below has been idle for days.
CLEAN_STALE_NOW=$(($(date +%s) + 4 * 86400))
export CLEAN_STALE_NOW

fail() {
	printf 'FAIL: %s\n' "$*" >&2
	exit 1
}

# 8 KiB occupies blocks everywhere; tiny files can be inlined and count as 0K.
file() {
	mkdir -p "${1%/*}"
	printf '%8192s' x >"$1"
}

# Marks files as written an hour before the fake clock.
touch_recent() {
	touch -m -d "$(stamp $((CLEAN_STALE_NOW - 3600)))" "$@"
}

cache_tag() {
	mkdir -p "$1"
	printf 'Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by %s.\n' "$2" >"$1/CACHEDIR.TAG"
}

cargo_target() {
	cache_tag "$1" cargo
	printf '{}\n' >"$1/.rustc_info.json"
}

src="$HOME/src"
cargo_target "$src/app/target"
file "$src/app/target/debug/deps/libapp.rlib"
touch_recent "$src/app/target/debug/deps/libapp.rlib"
file "$src/app/target/release/deps/libapp.rlib"
file "$src/app/target/notes.json"
cargo_target "$src/app/target/wt-old"
file "$src/app/target/wt-old/debug/app"
cargo_target "$src/app/target/wt-busy"
file "$src/app/target/wt-busy/debug/app"
file "$src/app/target/wt-busy/release/app"
touch_recent "$src/app/target/wt-busy/release/app"
# A profile still being built loses only its stale units. rustc hard-links
# objects between incremental/ and deps/.
hash=0123456789abcdef
busy="$src/busy/target/debug"
cargo_target "$src/busy/target"
file "$busy/.cargo-lock"
file "$busy/build/dep-$hash/out/$hash-c.o"
file "$busy/deps/libdep-$hash.rlib"
file "$busy/deps/old_test-$hash"
file "$busy/deps/old_test-$hash.cgu.rcgu.o"
file "$busy/deps/new_test-$hash"
file "$busy/incremental/app-old/s-1/query-cache.bin"
ln "$busy/deps/old_test-$hash.cgu.rcgu.o" "$busy/incremental/app-old/s-1/cgu.o"
file "$busy/incremental/app-new/s-1/dep-graph.bin"
file "$busy/incremental/app-new/s-1/query-cache.bin"
file "$busy/build/app/$hash/out/unit_test-$hash"
file "$busy/build/app/$hash/out/libapp-$hash.rlib"
touch_recent "$busy/deps/new_test-$hash" "$busy/incremental/app-new/s-1/dep-graph.bin"
# A process that has a profile open, as cargo does its lock, protects it.
open_profile="$src/open/target/debug"
cargo_target "$src/open/target"
file "$open_profile/.cargo-lock"
file "$open_profile/build/app/$hash/out/unit_test-$hash"
file "$open_profile/deps/new_test-$hash"
touch_recent "$open_profile/deps/new_test-$hash"
(
	exec 9<"$open_profile/.cargo-lock"
	exec sleep 300
) &
busy_pids+=("$!")
# Cargo does not tag a target dir that existed before it. Files beside
# its profiles may be the user's.
untagged="$src/untagged-target"
file "$untagged/debug/.cargo-lock"
file "$untagged/debug/build/app/$hash/out/app"
file "$untagged/release/deps/libdep-$hash.rlib"
file "$untagged/release/build/dep-$hash/output"
file "$untagged/data/run1.db"
# Sources whose directories share cargo's names.
file "$src/sources/core/incremental/view.rs"
file "$src/sources/core/deps/lib.rs"
file "$src/sources/core/build/main.rs"
cargo_target "$src/old/target"
file "$src/old/target/debug/app"
cache_tag "$src/app/.pytest_cache" pytest
file "$src/app/.pytest_cache/v/cache/lastfailed"
mkdir -p "$src/app/.venv"
printf 'Signature: 8a477f597d28d172789f06886806bc55' >"$src/app/.venv/CACHEDIR.TAG"
file "$src/app/.venv/pyvenv.cfg"
file "$src/app/.venv/lib/site.py"
cache_tag "$src/vendored/vendor/crate/docs" cargo
file "$src/vendored/vendor/crate/docs/index.html"
cache_tag "$HOME/.cargo/registry" cargo
file "$HOME/.cargo/registry/cache/crate.crate"
# Trashed projects stay restorable.
cargo_target "$XDG_DATA_HOME/Trash/files/gone/target"
file "$XDG_DATA_HOME/Trash/files/gone/target/debug/app"
cargo_target "$src/.Trash-$(id -u)/files/gone/target"
file "$src/.Trash-$(id -u)/files/gone/target/debug/app"

file "$XDG_DATA_HOME/pnpm/store/v3/files/00/a"
file "$XDG_DATA_HOME/pnpm/store/v11/files/00/a"
file "$XDG_DATA_HOME/pnpm/store/v11/links/a/node_modules/a/index.js"
file "$HOME/.colima/_lima/_disks/colima/datadisk"
file "$HOME/.cache/stale-app/data"
file "$HOME/.cache/fresh-app/data"
touch_recent "$HOME/.cache/fresh-app/data"
file "$HOME/.cache/huggingface/hub/model"
mkdir -p "$HOME/.cache/empty-app"
file "$HOME/.cache/nix/eval-cache-v6/old.sqlite"
file "$HOME/.cache/nix/eval-cache-v6/new.sqlite"
touch_recent "$HOME/.cache/nix/eval-cache-v6/new.sqlite"
# An unreadable cache dir is skipped, not fatal.
mkdir -m 000 "$HOME/.cache/nix/eval-cache-v7"
file "$HOME/.cache/nix/tarball-cache/HEAD"
file "$fixture/precious/data"
ln -s "$fixture/precious" "$HOME/.cache/linked"
file "$HOME/.npm/_cacache/index-v5/entry"
if [ "$(uname -s)" = Darwin ]; then
	file "$HOME/Library/Caches/old-app/data"
	file "$HOME/Library/Caches/com.apple.Safari/data"
fi

# Chromium and Electron apps keep caches beside profile data. Only
# Chromium's markers make a profile: Local State, or Preferences beside
# Network Persistent State.
if [ "$(uname -s)" = Darwin ]; then
	app_data="$HOME/Library/Application Support"
else
	app_data="$HOME/.config"
fi
file "$app_data/Chat/Local State"
file "$app_data/Chat/Preferences"
file "$app_data/Chat/Cache/Cache_Data/data"
file "$app_data/Chat/Service Worker/CacheStorage/origin/data"
file "$app_data/Chat/Service Worker/Database/data"
file "$app_data/Chat/Local Storage/leveldb/data"
file "$app_data/Browser/Local State"
file "$app_data/Browser/extensions_crx_cache/data"
file "$app_data/Browser/Profile 1/Preferences"
file "$app_data/Browser/Profile 1/Network/Network Persistent State"
file "$app_data/Browser/Profile 1/Code Cache/js/data"
file "$app_data/Team/Preferences"
file "$app_data/Team/Network Persistent State"
file "$app_data/Team/Cache/data"
file "$app_data/Editor/Cache/data"
file "$app_data/Notes/Preferences"
file "$app_data/Notes/Cache/data"
file "$app_data/Busy/Local State"
file "$app_data/Busy/Cache/data"
touch_recent "$app_data/Busy/Cache/data"
# GPU caches are small; recompiling them costs more than they free.
file "$app_data/Chat/GPUCache/data"

file "$tmp/old-build/out"
file "$tmp/.hidden/state"
file "$tmp/pipe/data"
mkfifo "$tmp/pipe/fifo"
: >"$tmp/empty.log"
file "$tmp/busy/data"
(cd "$tmp/busy" && exec sleep 300) &
busy_pids+=($!)

# Git: "origin" holds pushed history, so clones of it hold no unique work.
origin="$fixture/origin.git"
git init -q -b main "$src/proj"
printf 'target/\n.env\n' >"$src/proj/.gitignore"
git -C "$src/proj" add .gitignore
git -C "$src/proj" commit -qm init
git clone -q --bare "$src/proj" "$origin"
git -C "$src/proj" remote add origin "$origin"
git -C "$src/proj" fetch -q origin

worktree() {
	git -C "$src/proj" worktree add -q "$@"
}
worktree -b feature "$src/wt-clean"
cargo_target "$src/wt-clean/target"
file "$src/wt-clean/target/debug/app"
worktree -b dirty "$src/wt-dirty"
file "$src/wt-dirty/notes.txt"
worktree --detach "$src/wt-detached"
file "$src/wt-detached/only-here.txt"
git -C "$src/wt-detached" add only-here.txt
git -C "$src/wt-detached" commit -qm "only here"
worktree -b envwt "$src/wt-env"
file "$src/wt-env/.env"
worktree -b locked "$src/wt-locked"
git -C "$src/proj" worktree lock "$src/wt-locked"
worktree -b gone "$src/wt-gone"
rm -rf "$src/wt-gone"
worktree -b scratch "$tmp/scratch/proj"

# main squash-merges a branch's commit, uncommitted edit, and untracked
# file; a worktree with other content at one of those paths stays.
worktree -b squashed "$src/wt-squashed"
printf 'feature\n' >"$src/wt-squashed/feature.txt"
git -C "$src/wt-squashed" add feature.txt
git -C "$src/wt-squashed" commit -qm feature
printf 'target/\n.env\nlog/\n' >"$src/wt-squashed/.gitignore"
printf 'docs\n' >"$src/wt-squashed/docs.txt"
worktree -b diverged "$src/wt-diverged"
printf 'draft\n' >"$src/wt-diverged/feature.txt"
for name in feature.txt .gitignore docs.txt; do
	cat "$src/wt-squashed/$name" >"$src/proj/$name"
done
git -C "$src/proj" add feature.txt .gitignore docs.txt
git -C "$src/proj" commit -qm "squash feature"

# A task dir in an idle target holds a probe repository with local-only
# commits and a nested target dir. Planning around the probe reaches the
# nested target, and so does the nested target's own pass.
cargo_target "$src/old2/target"
file "$src/old2/target/debug/app"
git init -q -b main "$src/old2/target/task/probe"
file "$src/old2/target/task/probe/a.txt"
git -C "$src/old2/target/task/probe" add a.txt
git -C "$src/old2/target/task/probe" commit -qm probe
cargo_target "$src/old2/target/task/build"
file "$src/old2/target/task/build/debug/app"
# A clean clone (as cargo-dylint makes) does not protect its target dir.
cargo_target "$src/old3/target"
file "$src/old3/target/debug/app"
git clone -q "$origin" "$src/old3/target/dylint/clone"
git clone -q "$origin" "$tmp/dirty-clone"
file "$tmp/dirty-clone/wip.txt"
# A cache entry is planned around a clone with local work in it; a clean
# clone does not protect its entry.
git clone -q "$origin" "$HOME/.cache/tool/repo"
file "$HOME/.cache/tool/repo/wip.txt"
file "$HOME/.cache/tool/index"
git clone -q "$origin" "$HOME/.cache/clean-tool/repo"

# A tree unpacked into a temp root brings its own git config, so
# inspecting it would run the filter configured there. A repository
# embedded in another one runs its filter while git status enters it.
filtered_repo() {
	git init -q -b main "$1"
	file "$1/a.txt"
	printf '* filter=x\n' >"$1/.gitattributes"
	git -C "$1" add a.txt .gitattributes
	git -C "$1" commit -qm init
	git -C "$1" config filter.x.clean "touch $2"
	# Stat data that no longer matches the index makes git filter a.txt.
	touch -m -d "$(stamp $((CLEAN_STALE_NOW - 5 * 86400)))" "$1/a.txt"
}
filtered_marker="$fixture/filter-ran"
embedded_marker="$fixture/embedded-filter-ran"
promisor_marker="$fixture/promisor-ran"
filtered_repo "$tmp/filtered" "$filtered_marker"
git init -q -b main "$tmp/embedding"
filtered_repo "$tmp/embedding/inner" "$embedded_marker"
git -C "$tmp/embedding" update-index --add --cacheinfo "160000,$(git -C "$tmp/embedding/inner" rev-parse HEAD),inner"
git -C "$tmp/embedding" commit -qm embed

# An unpacked repo with promisor/uploadpack config and a gone worktree must
# trigger neither a lazy fetch nor an unguarded worktree prune.
git init -q -b main "$tmp/promisor"
file "$tmp/promisor/a.txt"
git -C "$tmp/promisor" add a.txt
git -C "$tmp/promisor" commit -qm init
git -C "$tmp/promisor" worktree add -q -b gone "$tmp/promisor-wt"
rm -rf "$tmp/promisor-wt"
git -C "$tmp/promisor" config core.repositoryformatversion 1
git -C "$tmp/promisor" config extensions.partialclone origin
git -C "$tmp/promisor" config remote.origin.url "$origin"
git -C "$tmp/promisor" config remote.origin.promisor true
git -C "$tmp/promisor" config remote.origin.uploadpack "touch $promisor_marker"

# omp task copies, each with an owner record.
(exit 0) &
dead_pid=$!
wait "$dead_pid"
live_start="$(ps -o lstart= -p $$)"
omp_copy() {
	git clone -q "$origin" "$1/m"
	printf '{"pid":%s,"id":"task","startToken":"%s"}' "$2" "$3" >"$1/.omp-isolation-owner.json"
}
omp_copy "$HOME/.omp/wt/dead" "$dead_pid" "$live_start"
omp_copy "$HOME/.omp/wt/live" $$ "$live_start"
omp_copy "$HOME/.omp/wt/reused" $$ "Thu Jan  1 00:00:00 1970"
omp_copy "$HOME/.omp/wt/dirty" "$dead_pid" "$live_start"
file "$HOME/.omp/wt/dirty/m/wip.txt"

# Nix: eight old profile generations, seven recent ones, out-links, and
# dev shells.
profiles="$HOME/.local/state/nix/profiles"
mkdir -p "$profiles"
for generation in 1 2 3 4 5 6 7 8; do
	ln -s "/nix/store/fake-profile-$generation" "$profiles/profile-$generation-link"
done
ln -s profile-8-link "$profiles/profile"
for generation in 1 2 3 4 5 6 7; do
	ln -s "/nix/store/fake-channels-$generation" "$profiles/channels-$generation-link"
	touch -h -m -d "$(stamp $((CLEAN_STALE_NOW - 3600)))" "$profiles/channels-$generation-link"
done
ln -s channels-7-link "$profiles/channels"
ln -s /nix/store/fake-proj "$src/proj/result"
ln -s /nix/store/fake-fresh "$src/proj/result-fresh"
touch -h -m -d "$(stamp $((CLEAN_STALE_NOW - 3600)))" "$src/proj/result-fresh"
ln -s "$fixture/precious" "$src/proj/result-local"
for project in envproj busyenv; do
	mkdir -p "$src/$project/.direnv"
	ln -s /nix/store/fake-shell "$src/$project/.direnv/flake-profile-x"
	file "$src/$project/.direnv/flake-profile-x.rc"
done
(cd "$src/busyenv" && exec sleep 300) &
busy_pids+=($!)

# rustup: what pins, defaults, channels, and recent use keep.
toolchains="$HOME/.rustup/toolchains"
for name in stable nightly 1.70.0 1.71.0 1.72.0 1.80.0 1.81.0 nightly-2026-01-01 nightly-2026-02-02 nightly-2026-03-03; do
	file "$toolchains/$name-test-host/bin/rustc"
done
file "$toolchains/1.75.0-other-host/bin/rustc"
# An idle dylint driver goes and frees its toolchain; a used one keeps it.
drivers="$HOME/.dylint_drivers"
file "$drivers/nightly-2026-02-02-test-host/dylint-driver"
file "$drivers/nightly-2026-03-03-test-host/dylint-driver"
touch_recent "$drivers/nightly-2026-03-03-test-host/dylint-driver"
file "$drivers/README.txt"
touch_recent "$toolchains/1.81.0-test-host/bin/rustc"
mkdir -p "$src/pinned" "$src/pinned2" "$src/legacy" "$src/old/target/copy"
printf '[toolchain]\nchannel = "1.80.0"\n' >"$src/pinned/rust-toolchain.toml"
printf '1.80.0\n' >"$src/pinned2/rust-toolchain"
printf '1.72.0\n' >"$src/legacy/rust-toolchain"
# Inside a target dir this run deletes, so it pins nothing.
printf '[toolchain]\nchannel = "1.71.0"\n' >"$src/old/target/copy/rust-toolchain.toml"
uninstalled=(1.70.0-test-host 1.71.0-test-host nightly-2026-01-01-test-host nightly-2026-02-02-test-host)
installed=(stable-test-host nightly-test-host 1.72.0-test-host 1.80.0-test-host 1.81.0-test-host 1.75.0-other-host nightly-2026-03-03-test-host)

# A recent read keeps a cache. Reads of what clean-stale reads itself, as
# an earlier run leaves them under Linux relatime, change nothing.
read_recently() {
	touch -a -d "$(stamp $((CLEAN_STALE_NOW - 3600)))" "$@"
}
file "$HOME/.cache/read-app/data"
read_recently "$HOME/.cache/read-app/data"
read_recently "$src/old/target/CACHEDIR.TAG" "$src/old/target/copy/rust-toolchain.toml" \
	"$HOME/.omp/wt/dead/.omp-isolation-owner.json" "$tmp/scratch/proj/.git" \
	"$src/old3/target/dylint/clone/.git/HEAD" "$src/old3/target/dylint/clone/.gitignore"

run() {
	bash "$script" "$@"
}

assert_gone() {
	local path
	for path in "$@"; do
		if [ -e "$path" ] || [ -L "$path" ]; then
			fail "expected deleted: $path"
		fi
	done
}

assert_kept() {
	local path
	for path in "$@"; do
		if [ ! -e "$path" ] && [ ! -L "$path" ]; then
			fail "expected kept: $path"
		fi
	done
}

expected_gone=(
	"$src/app/target/release"
	"$src/app/target/notes.json"
	"$src/app/target/wt-old"
	"$src/app/target/wt-busy/debug"
	"$src/old/target"
	"$untagged/debug"
	"$untagged/release"
	"$XDG_DATA_HOME/pnpm/store/v3"
	"$src/old2/target/debug"
	"$src/old2/target/task/build"
	"$src/old3/target"
	"$src/app/.pytest_cache"
	"$src/wt-clean"
	"$src/wt-squashed"
	"$HOME/.cache/stale-app"
	"$HOME/.cache/nix/eval-cache-v6/old.sqlite"
	"$HOME/.cache/nix/tarball-cache"
	"$HOME/.npm/_cacache"
	"$app_data/Chat/Cache"
	"$app_data/Chat/Service Worker/CacheStorage"
	"$app_data/Browser/extensions_crx_cache"
	"$app_data/Browser/Profile 1/Code Cache"
	"$app_data/Team/Cache"
	"$HOME/.cache/tool/index"
	"$HOME/.cache/clean-tool"
	"$HOME/.omp/wt/dead"
	"$HOME/.omp/wt/reused"
	"$drivers/nightly-2026-02-02-test-host"
	"$tmp/old-build"
	"$tmp/scratch"
	"$src/proj/result"
	"$src/envproj/.direnv"
)
stale_units=(
	"$busy/deps/old_test-$hash"
	"$busy/deps/old_test-$hash.cgu.rcgu.o"
	"$busy/incremental/app-old"
	"$busy/build/app/$hash/out/unit_test-$hash"
)
expected_kept=(
	"$src/app/target/CACHEDIR.TAG"
	"$src/app/target/debug/deps/libapp.rlib"
	"$src/app/target/wt-busy/release/app"
	"$busy/.cargo-lock"
	"$busy/build/dep-$hash/out/$hash-c.o"
	"$busy/deps/libdep-$hash.rlib"
	"$busy/deps/new_test-$hash"
	"$busy/incremental/app-new/s-1/query-cache.bin"
	"$busy/build/app/$hash/out/libapp-$hash.rlib"
	"$untagged/data/run1.db"
	"$src/sources/core/incremental/view.rs"
	"$src/sources/core/deps/lib.rs"
	"$src/sources/core/build/main.rs"
	"$XDG_DATA_HOME/pnpm/store/v11/files/00/a"
	"$HOME/.colima/_lima/_disks/colima/datadisk"
	"$src/app/.venv/lib/site.py"
	"$src/vendored/vendor/crate/docs/index.html"
	"$HOME/.cargo/registry/cache/crate.crate"
	"$drivers/nightly-2026-03-03-test-host/dylint-driver"
	"$drivers/README.txt"
	"$XDG_DATA_HOME/Trash/files/gone/target/debug/app"
	"$src/.Trash-$(id -u)/files/gone/target/debug/app"
	"$HOME/.cache/fresh-app/data"
	"$HOME/.cache/read-app"
	"$HOME/.cache/huggingface/hub/model"
	"$HOME/.cache/empty-app"
	"$HOME/.cache/nix/eval-cache-v6/new.sqlite"
	"$HOME/.cache/linked"
	"$app_data/Chat/Local State"
	"$app_data/Chat/Preferences"
	"$app_data/Chat/Service Worker/Database/data"
	"$app_data/Chat/Local Storage/leveldb/data"
	"$app_data/Editor/Cache/data"
	"$app_data/Notes/Cache/data"
	"$app_data/Busy/Cache/data"
	"$app_data/Chat/GPUCache/data"
	"$fixture/precious/data"
	"$tmp/.hidden/state"
	"$tmp/pipe/data"
	"$tmp/empty.log"
	"$tmp/dirty-clone/wip.txt"
	"$HOME/.cache/tool/repo/wip.txt"
	"$src/old2/target/task/probe/a.txt"
	"$tmp/filtered/a.txt"
	"$tmp/embedding/inner/a.txt"
	"$tmp/promisor/a.txt"
	"$src/wt-dirty/notes.txt"
	"$src/wt-diverged/feature.txt"
	"$src/wt-detached"
	"$src/wt-env/.env"
	"$src/wt-locked"
	"$HOME/.omp/wt/live/m"
	"$HOME/.omp/wt/dirty/m/wip.txt"
	"$src/proj/result-fresh"
	"$src/proj/result-local"
	"$profiles/profile-4-link"
	"$profiles/channels-1-link"
)
expected_notes=(
	"$src/wt-dirty: uncommitted changes"
	"$src/wt-diverged: uncommitted changes"
	"$src/wt-detached: HEAD is on no branch, tag, or remote"
	"$src/wt-env: ignored .env may not be regenerable"
	"$src/wt-locked: locked worktree"
	"$src/old2/target/task/probe: commits no remote or tag holds"
	"$tmp/dirty-clone: uncommitted changes"
	"$HOME/.cache/tool/repo: uncommitted changes"
	"$tmp/filtered: repository config can run commands; not inspected"
	"$tmp/embedding: has submodules"
	"$tmp/promisor: repository config can run commands; not inspected"
	"$tmp/promisor/.git: repository config can run commands; not inspected"
	"$HOME/.omp/wt/dirty/m: uncommitted changes (orphaned omp task copy)"
	"$toolchains/1.80.0-test-host: selected by $src/pinned/rust-toolchain.toml and 1 more"
	"$toolchains/1.72.0-test-host: selected by $src/legacy/rust-toolchain"
	"$toolchains/nightly-2026-03-03-test-host: selected by the dylint driver $drivers/nightly-2026-03-03-test-host"
)
if [ "$(uname -s)" = Darwin ]; then
	expected_gone+=("$HOME/Library/Caches/old-app")
	expected_kept+=("$HOME/Library/Caches/com.apple.Safari/data")
fi
if [ -e "$bin/lsof" ] || [ -d /proc/self/fd ]; then
	expected_kept+=("$tmp/busy/data" "$src/busyenv/.direnv" "$open_profile/build/app/$hash/out/unit_test-$hash")
	expected_notes+=("$open_profile: open in a process; its stale units were not checked")
fi

for bad_age in 0 5x 1w 1234567h; do
	set +e
	run --age "$bad_age" --dry-run >/dev/null 2>&1
	status=$?
	set -e
	[ "$status" -eq 2 ] || fail "--age $bad_age: expected status 2, got $status"
done

# Paths the plan lists for deletion, without their sizes.
planned() {
	printf '%s\n' "$output" | awk '/^  / { sub(/^ +[^ ]+  /, ""); sub(/ \((git worktree remove|nix out-link)\)$/, ""); sub(/ \(git worktree remove --force: [^)]*\)$/, ""); print }'
}

# Fails when the plan deletes paths rather than only running collectors.
expect_no_deletions() {
	if planned | grep -q '^/'; then
		fail "$1 planned deletions:$nl$output"
	fi
}

# Run the independent read-only checks concurrently against the finished fixture.
bin_nops="$fixture/bin-nops"
mkdir -p "$bin_nops"
for entry in "$bin"/*; do
	[ "${entry##*/}" = ps ] && continue
	ln -s "$entry" "$bin_nops/${entry##*/}"
done
printf '#!%s\nexit 1\n' "$bash_path" >"$bin_nops/ps"
chmod +x "$bin_nops/ps"

out_200h="$fixture/out-200h"
out_badtemp="$fixture/out-badtemp"
out_main="$fixture/out-main"
out_nops="$fixture/out-nops"
out_nolsof="$fixture/out-nolsof"
out_nonint="$fixture/out-nonint"

run --age 200h --dry-run >"$out_200h" &
pid_200h=$!

(
	export CLEAN_STALE_TEMP_ROOTS="$src:/"
	run --dry-run
) >"$out_badtemp" 2>&1 &
pid_badtemp=$!

run --dry-run >"$out_main" &
pid_main=$!

PATH="$bin_nops" run --dry-run >"$out_nops" &
pid_nops=$!

pid_nolsof=""
if [ -e "$bin/lsof" ] && [ -d /proc/self/fd ]; then
	bin_nolsof="$fixture/bin-nolsof"
	mkdir -p "$bin_nolsof"
	for entry in "$bin"/*; do
		[ "${entry##*/}" = lsof ] && continue
		ln -s "$entry" "$bin_nolsof/${entry##*/}"
	done
	PATH="$bin_nolsof" run --dry-run >"$out_nolsof" &
	pid_nolsof=$!
fi

run </dev/null >"$out_nonint" 2>&1 &
pid_nonint=$!

rc=0
wait "$pid_200h" || rc=$?
[ "$rc" -eq 0 ] || fail "200h dry run failed (status $rc):$nl$(cat "$out_200h")"
rc=0
wait "$pid_badtemp" || rc=$?
[ "$rc" -eq 0 ] || fail "bad temp roots dry run failed (status $rc):$nl$(cat "$out_badtemp")"
rc=0
wait "$pid_main" || rc=$?
[ "$rc" -eq 0 ] || fail "main dry run failed (status $rc):$nl$(cat "$out_main")"
rc=0
wait "$pid_nops" || rc=$?
[ "$rc" -eq 0 ] || fail "no-ps dry run failed (status $rc):$nl$(cat "$out_nops")"
if [ -n "$pid_nolsof" ]; then
	rc=0
	wait "$pid_nolsof" || rc=$?
	[ "$rc" -eq 0 ] || fail "no-lsof dry run failed (status $rc):$nl$(cat "$out_nolsof")"
fi
status=0
wait "$pid_nonint" || status=$?
[ "$status" -eq 1 ] || fail "non-interactive run without --yes: expected status 1, got $status"

# Nothing in the fixture is 200 hours old yet.
output="$(cat "$out_200h")"
expect_no_deletions "200h threshold"

# Every idle entry of a temp root goes, so / and roots in HOME are refused.
output="$(cat "$out_badtemp")"
for root in "$src" /; do
	case "$output" in *"skipping temp dir $root: it is / or inside HOME"*) ;; *) fail "temp root $root was accepted" ;; esac
done
if planned | grep -Fxq -- "$src/legacy"; then
	fail "a temp root inside HOME swept $src/legacy"
fi

output="$(cat "$out_main")"
for marker in "$filtered_marker" "$embedded_marker" "$promisor_marker"; do
	[ ! -e "$marker" ] || fail "dry run ran a command from a checkout's git config: $marker"
done
for path in "${expected_gone[@]}"; do
	planned | grep -Fxq -- "$path" || fail "dry run does not list $path${nl}$output"
done
for path in "${expected_kept[@]}"; do
	if planned | grep -Fxq -- "$path"; then
		fail "dry run lists kept path $path"
	fi
done
duplicate="$(planned | awk 'seen[$0]++ { print; exit }')"
[ -z "$duplicate" ] || fail "dry run lists $duplicate twice"
for line in "${expected_notes[@]}"; do
	case "$output" in *"  $line$nl"* | *"  $line") ;; *) fail "dry run does not report kept $line${nl}$output" ;; esac
done
# Four 8 KiB files: the object linked from two places counts once.
case "$output" in *" 32K  $busy (stale units only)$nl"*) ;; *) fail "dry run does not size the stale units of $busy${nl}$output" ;; esac
case "$output" in *"  $HOME/.colima/_lima/_disks/colima/datadisk: 8K VM disk idle for 36h"*) ;; *) fail "dry run does not note the idle VM disk${nl}$output" ;; esac
case "$output" in *"$src/wt-squashed (git worktree remove --force: diff already in the default branch)$nl"*) ;; *) fail "dry run does not force-remove the squash-merged worktree${nl}$output" ;; esac
case "$output" in *"$src/proj/.git: prune 1 stale worktree entries"*) ;; *) fail "dry run does not prune the gone worktree${nl}$output" ;; esac
case "$output" in *"$profiles/profile: delete generations 1 2 3$nl"*) ;; *) fail "dry run does not delete old generations${nl}$output" ;; esac
case "$output" in *"$profiles/channels:"*) fail "dry run deletes recent generations" ;; esac
for name in "${uninstalled[@]}"; do
	case "$output" in *"rustup toolchain uninstall $name$nl"*) ;; *) fail "dry run does not uninstall $name${nl}$output" ;; esac
done
for name in "${installed[@]}"; do
	case "$output" in *"rustup toolchain uninstall $name$nl"*) fail "dry run uninstalls $name" ;; esac
done
case "$output" in *"cargo +nightly -Zgc clean gc --max-src-age=2160minutes --max-git-co-age=2160minutes$nl"*) ;; *) fail "dry run does not run cargo gc${nl}$output" ;; esac
[ ! -s "$calls" ] || fail "dry run ran collectors:$nl$(cat "$calls")"
assert_kept "${expected_gone[@]}" "${expected_kept[@]}" "${stale_units[@]}"

# Without lsof, Linux reads open files from /proc, where many fds link to
# sockets, pipes, and anonymous inodes rather than paths.
if [ -n "$pid_nolsof" ]; then
	output="$(cat "$out_nolsof")"
	for path in "$tmp/busy" "$src/busyenv/.direnv"; do
		if planned | grep -Fxq -- "$path"; then
			fail "dry run without lsof lists busy path $path"
		fi
	done
fi

# A ps without start times (BusyBox) cannot tell an owner is gone.
output="$(cat "$out_nops")"
if planned | grep -Fxq -- "$HOME/.omp/wt/live"; then
	fail "dry run without ps start times lists the live omp copy"
fi

# Cargo GC runs only with a nightly already installed; it never installs one.
mv "$toolchains/nightly-test-host" "$fixture/nightly-test-host"
output="$(run --dry-run)"
mv "$fixture/nightly-test-host" "$toolchains/nightly-test-host"
case "$output" in *"clean gc"*) fail "dry run without a nightly runs cargo gc" ;; esac
[ ! -s "$calls" ] || fail "dry run without a nightly ran:$nl$(cat "$calls")"
assert_kept "${expected_gone[@]}"

# Runs that delete never overlap: a live lock holder stops the next one.
lock="$HOME/.local/state/clean-stale.lock"
mkdir -p "${lock%/*}"
sleep 300 &
holder=$!
busy_pids+=("$holder")
ln -s "$holder" "$lock"
status=0
output="$(run --yes 2>&1)" || status=$?
[ "$status" -eq 1 ] || fail "run --yes beside a live lock: expected status 1, got $status:$nl$output"
case "$output" in *"another run (pid $holder)"*) ;; *) fail "run --yes beside a live lock does not name it:$nl$output" ;; esac
assert_kept "${expected_gone[@]}"
kill "$holder"
wait "$holder" 2>/dev/null || true

# The holder has exited, so this run takes its lock over.
if ! output="$(run --yes 2>&1)"; then
	fail "run --yes failed:$nl$output"
fi
case "$output" in *"taking over the lock of exited run $holder"*) ;; *) fail "run --yes did not take over the stale lock:$nl$output" ;; esac
[ ! -L "$lock" ] || fail "run --yes left its lock behind"
assert_gone "${expected_gone[@]}" "${stale_units[@]}"
assert_kept "${expected_kept[@]}"
for name in "${uninstalled[@]}"; do
	assert_gone "$toolchains/$name"
done
for name in "${installed[@]}"; do
	assert_kept "$toolchains/$name"
done

# Deletions run first and nix-store --gc runs last, once roots are gone.
expected_calls="rustup toolchain uninstall 1.70.0-test-host
rustup toolchain uninstall 1.71.0-test-host
rustup toolchain uninstall nightly-2026-01-01-test-host
rustup toolchain uninstall nightly-2026-02-02-test-host
nix-env --profile $profiles/profile --delete-generations 1 2 3
docker image prune --all --force --filter until=2160m
docker builder prune --force --filter until=2160m
cargo +nightly -Zgc clean gc --max-src-age=2160minutes --max-git-co-age=2160minutes
nix-store --gc"
[ "$(cat "$calls")" = "$expected_calls" ] || fail "collector calls:$nl$(cat "$calls")${nl}expected:$nl$expected_calls"

# Removal kept the branches, pruned entries for gone directories, and left
# every protected worktree registered.
for branch in feature scratch gone squashed; do
	git -C "$src/proj" rev-parse -q --verify "refs/heads/$branch" >/dev/null || fail "branch $branch was deleted"
done
registered="$(git -C "$src/proj" worktree list --porcelain | sed -n 's/^worktree //p')"
for path in "$src/wt-clean" "$src/wt-gone" "$tmp/scratch/proj" "$src/wt-squashed"; do
	case "$nl$registered$nl" in *"$nl$path$nl"*) fail "worktree $path is still registered" ;; esac
done
for path in "$src/wt-dirty" "$src/wt-detached" "$src/wt-env" "$src/wt-locked" "$src/wt-diverged"; do
	case "$nl$registered$nl" in *"$nl$path$nl"*) ;; *) fail "worktree $path was unregistered" ;; esac
done

# A second run finds nothing new to delete.
output="$(run --dry-run)"
expect_no_deletions "second run"
