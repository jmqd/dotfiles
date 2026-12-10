#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
backup_ext="${HM_BACKUP_EXT:-hm-backup}"
bootstrap_user_env="${HM_BOOTSTRAP_USER:-}"
current_user="${HM_USER:-${bootstrap_user_env:-${USER:-$(id -un)}}}"
refresh_home_manager="${HM_REFRESH:-0}"
print_build_logs="${HM_PRINT_BUILD_LOGS:-0}"
verbose_home_manager="${HM_VERBOSE:-0}"
accept_flake_config="${HM_ACCEPT_FLAKE_CONFIG:-1}"
offline_mode="${HM_OFFLINE:-0}"
home_profile="${HM_PROFILE:-full}"
os_name="$(uname -s)"
readonly repo_root backup_ext bootstrap_user_env current_user refresh_home_manager print_build_logs verbose_home_manager accept_flake_config offline_mode home_profile os_name

refuse_on_nixos_standalone_home_manager() {
	if [[ "$os_name" != "Linux" ]] || [[ ! -r /etc/os-release ]]; then
		return
	fi

	local host_name

	# shellcheck disable=SC1091
	. /etc/os-release

	if [[ "${ID:-}" == "nixos" ]]; then
		host_name="$(hostname -s 2>/dev/null || hostname)"
		cat >&2 <<EOF
This repo manages NixOS hosts through flake-native system rebuilds.
Run:
  sudo nixos-rebuild switch --flake ${repo_root}#${host_name}

For jmws specifically:
  sudo nixos-rebuild switch --flake ${repo_root}#jmws
EOF
		exit 1
	fi
}

linux_profile_suffix() {
	case "$home_profile" in
	full)
		printf '%s\n' ""
		;;
	lite)
		printf '%s\n' "-lite"
		;;
	*)
		echo "Unsupported HM_PROFILE: $home_profile (expected full or lite)" >&2
		exit 1
		;;
	esac
}

# Darwin profiles: full (personal Mac) or work. The work profile exports
# HM_PROFILE=work, so later switches on that machine stay on it.
darwin_target() {
	case "$home_profile" in
	full)
		printf '%s\n' "macos-aarch64"
		;;
	work)
		printf '%s\n' "work-macos-aarch64"
		;;
	*)
		echo "Unsupported HM_PROFILE on macOS: $home_profile (expected full or work)" >&2
		exit 1
		;;
	esac
}

detect_flake_ref() {
	local profile_suffix target
	case "${os_name}:$(uname -m)" in
	Darwin:arm64)
		target="$(darwin_target)" || return
		printf '%s\n' "${repo_root}#${target}"
		;;
	Linux:aarch64)
		profile_suffix="$(linux_profile_suffix)" || return
		printf '%s\n' "${repo_root}#linux-aarch64${profile_suffix}"
		;;
	Linux:x86_64)
		profile_suffix="$(linux_profile_suffix)" || return
		printf '%s\n' "${repo_root}#linux-x86_64${profile_suffix}"
		;;
	*)
		cat >&2 <<'EOF'
Unable to infer a Home Manager flake target for this machine.
Pass one explicitly, for example:
  bin/hm-switch.sh ~/src/dotfiles#macos-aarch64
EOF
		exit 1
		;;
	esac
}

home_manager_hit_app_management_error() {
	local log_file="$1"
	grep -Fq "permission denied when trying to update apps" "$log_file" ||
		grep -Fq "home-manager requires permission to update your apps" "$log_file"
}

open_app_management_settings() {
	if [[ "$os_name" != "Darwin" ]]; then
		return
	fi

	open -a "System Settings" >/dev/null 2>&1 || true
}

prompt_for_app_management_permission() {
	local terminal_app="${TERM_PROGRAM:-your terminal emulator}"

	cat >&2 <<EOF

Home Manager needs macOS App Management permission to update ~/Applications/Home Manager Apps.
Grant permission to ${terminal_app} in:
  System Settings > Privacy & Security > App Management

I'll open System Settings now. After granting permission, return here and press Enter to retry once.
EOF

	open_app_management_settings

	if [[ -t 0 ]]; then
		read -r -p "Press Enter to retry Home Manager..."
	else
		echo >&2 "No interactive tty detected; retrying Home Manager once immediately."
	fi
}

run_home_manager_switch() {
	local -a cmd=("$@")
	local log_file
	local status
	local attempt

	# BSD mktemp only expands trailing Xs, so the template must end with them.
	log_file="$(mktemp "${TMPDIR:-/tmp}/hm-switch.log.XXXXXX")"

	for attempt in 1 2; do
		: >"$log_file"

		if "${cmd[@]}" 2>&1 | tee "$log_file"; then
			rm -f "$log_file"
			return 0
		else
			status=$?
		fi

		if [[ "$os_name" == "Darwin" ]] && [[ $attempt -eq 1 ]] && home_manager_hit_app_management_error "$log_file"; then
			prompt_for_app_management_permission
			continue
		fi

		rm -f "$log_file"
		return "$status"
	done

	rm -f "$log_file"
	return 1
}

refuse_on_nixos_standalone_home_manager

flake_ref=""

if [[ $# -gt 0 && ${1:0:1} != "-" ]]; then
	flake_ref="$1"
	shift
else
	flake_ref="$(detect_flake_ref)"
fi

use_eval_cores=0
if [[ "$(nix --version 2>/dev/null || true)" == *"Determinate Nix"* ]]; then
	use_eval_cores=1
fi

use_impure=0
if [[ "$os_name" == "Darwin" ]]; then
	needs_darwin_bootstrap=0
	if [[ -n "$bootstrap_user_env" && "$bootstrap_user_env" != "jmq" ]] ||
		[[ "$current_user" != "jmq" ]] ||
		[[ -n "${HOME:-}" && "$HOME" != "/Users/jmq" ]]; then
		needs_darwin_bootstrap=1
	fi

	case "$flake_ref" in
	*"#macos-aarch64-bootstrap" | *"#work-macos-aarch64-bootstrap")
		use_impure=1
		;;
	*"#macos-aarch64" | *"#work-macos-aarch64")
		if [[ "$needs_darwin_bootstrap" == "1" ]]; then
			flake_ref="${flake_ref}-bootstrap"
			use_impure=1
		fi
		;;
	*)
		if [[ "$needs_darwin_bootstrap" == "1" ]]; then
			use_impure=1
		fi
		;;
	esac
fi

if [[ "$refresh_home_manager" != "1" ]] && command -v home-manager >/dev/null 2>&1; then
	home_manager_cmd=(home-manager)
	if [[ "$accept_flake_config" == "1" ]]; then
		home_manager_cmd+=(--option accept-flake-config true)
	fi
	if [[ "$offline_mode" == "1" ]]; then
		home_manager_cmd+=(--option substitute false)
	fi
else
	home_manager_cmd=(nix run)
	if [[ "$use_eval_cores" == "1" ]]; then
		home_manager_cmd+=(--option eval-cores 0)
	fi
	if [[ "$accept_flake_config" == "1" ]]; then
		home_manager_cmd+=(--accept-flake-config)
	fi
	if [[ "$offline_mode" == "1" ]]; then
		home_manager_cmd+=(--offline)
	fi
	if [[ "$refresh_home_manager" == "1" ]]; then
		home_manager_cmd+=(--refresh)
	fi
	# Use this flake's locked Home Manager input instead of the moving GitHub ref.
	home_manager_cmd+=("${repo_root}#home-manager" --)
fi

if [[ "$use_eval_cores" == "1" ]]; then
	home_manager_cmd+=(--option eval-cores 0)
fi

if [[ "$print_build_logs" == "1" ]]; then
	home_manager_cmd+=(--print-build-logs)
fi

if [[ "$verbose_home_manager" == "1" ]]; then
	home_manager_cmd+=(--verbose)
fi

home_manager_cmd+=(switch)

if [[ "$use_impure" == "1" ]]; then
	home_manager_cmd+=(--impure --flake "$flake_ref" -b "$backup_ext" "$@")
else
	home_manager_cmd+=(--flake "$flake_ref" -b "$backup_ext" "$@")
fi

if [[ "$use_impure" == "1" ]]; then
	run_home_manager_switch env HM_BOOTSTRAP_USER="$current_user" "${home_manager_cmd[@]}"
else
	run_home_manager_switch "${home_manager_cmd[@]}"
fi

# System trust needs root, so Home Manager cannot own it. Work machines
# keep their managed trust store.
case "$flake_ref" in
*"#work-"*) ;;
*) "$repo_root/bin/setup-homelab-ca.sh" ;;
esac
