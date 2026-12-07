#!/bin/sh
# Print one compact JSON object per open pull request matching a GitHub
# search (default: authored by you), with the facts needed to rank them by
# mergeability: draft, merge state, review decision, unresolved threads, and
# CI results. Reads GitHub through `gh`; changes nothing.
set -u

say() { printf '%s: %s\n' "${0##*/}" "$1" >&2; }
err() {
	say "error: $1"
	exit 1
}
check_cmd() { command -v "$1" >/dev/null 2>&1; }
need_cmd() { check_cmd "$1" || err "need '$1' (command not found)"; }

usage() {
	cat <<'EOF'
Usage: pr-triage.sh [--author LOGIN] [QUALIFIER...]

Lists open, unarchived pull requests by LOGIN (default @me) as JSON Lines.
QUALIFIERs are extra GitHub search terms, for example:

  pr-triage.sh org:tursodatabase
  pr-triage.sh repo:supabase/supabase draft:false
  pr-triage.sh --author octocat user:octocat

Fields: repo, number, url, title, draft, createdAt, updatedAt, base, size,
mergeable (MERGEABLE|CONFLICTING|UNKNOWN), mergeState (CLEAN|BEHIND|BLOCKED|
DIRTY|UNSTABLE|HAS_HOOKS|DRAFT|UNKNOWN), reviewDecision, reviews,
reviewRequests, comments, threads {unresolved, awaitingAuthor, outdated},
ci {state (SUCCESS|FAILURE|ERROR|PENDING|EXPECTED|NONE), total,
failing[{name,bucket,url}], pending[name]}.

threads.awaitingAuthor counts unresolved threads whose last comment is not
by the PR author, so the author owes a reply or a fix. ci.failing and
ci.pending are listed only when ci.state is not SUCCESS or NONE; when that
lookup fails, ci.detail is "unavailable".
EOF
}

# 50 PRs per page keeps each response well under GraphQL node and time
# limits. Check names are not fetched here: large repos run hundreds of
# checks per commit, beyond one page of contexts.
# shellcheck disable=SC2016 # GraphQL variables, not shell expansions.
QUERY='query($q: String!, $endCursor: String) {
  search(query: $q, type: ISSUE, first: 50, after: $endCursor) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest {
      url number title isDraft createdAt updatedAt
      additions deletions changedFiles baseRefName
      repository { nameWithOwner }
      author { login }
      mergeable mergeStateStatus reviewDecision
      reviewRequests { totalCount }
      latestOpinionatedReviews(first: 20) { nodes { state author { login } } }
      comments { totalCount }
      reviewThreads(first: 100) { nodes {
        isResolved isOutdated
        comments(last: 1) { nodes { author { login } } }
      } }
      commits(last: 1) { nodes { commit { statusCheckRollup {
        state
        contexts { checkRunCount statusContextCount }
      } } } }
    } }
  }
}'

# shellcheck disable=SC2016 # jq variables, not shell expansions.
DIGEST='.data.search.nodes[] | select(.url != null) | . as $pr
| .commits.nodes[0].commit.statusCheckRollup as $rollup
| [.reviewThreads.nodes[] | select(.isResolved | not)] as $open
| {
    repo: .repository.nameWithOwner, number, url, title, draft: .isDraft,
    createdAt, updatedAt, base: .baseRefName,
    size: "+\(.additions)/-\(.deletions) in \(.changedFiles) files",
    mergeable, mergeState: .mergeStateStatus, reviewDecision,
    reviews: [.latestOpinionatedReviews.nodes[] | "\(.author.login // "ghost"):\(.state)"],
    reviewRequests: .reviewRequests.totalCount,
    comments: .comments.totalCount,
    threads: {
      unresolved: ($open | length),
      awaitingAuthor: ([$open[] | select(.comments.nodes[0].author.login != $pr.author.login)] | length),
      outdated: ([$open[] | select(.isOutdated)] | length)
    },
    ci: {
      state: ($rollup.state // "NONE"),
      total: (($rollup.contexts.checkRunCount // 0) + ($rollup.contexts.statusContextCount // 0))
    }
  }'

# shellcheck disable=SC2016 # jq variables, not shell expansions.
MERGE_CHECKS='.ci += {
  failing: [$checks[] | select(.bucket == "fail" or .bucket == "cancel") | {name, bucket, url: .link}],
  pending: [$checks[] | select(.bucket == "pending") | .name]
}'

# Prints the PR line with failing and pending check names added. `gh pr
# checks` exits non-zero whenever a check fails or is pending, so success is
# judged by whether it printed a JSON array.
with_check_names() {
	_line="$1"
	_url="$2"
	_checks="$(gh pr checks "$_url" --json name,bucket,link 2>/dev/null)"
	case "$_checks" in
	\[*) printf '%s\n' "$_line" | jq -c --argjson checks "$_checks" "$MERGE_CHECKS" ;;
	*)
		say "could not list checks for $_url"
		printf '%s\n' "$_line" | jq -c '.ci.detail = "unavailable"'
		;;
	esac
}

main() {
	author="@me"
	while [ $# -gt 0 ]; do
		case "$1" in
		-h | --help)
			usage
			return 0
			;;
		--author)
			[ $# -ge 2 ] || err "--author needs a login"
			author="$2"
			shift 2
			;;
		--)
			shift
			break
			;;
		-*)
			usage >&2
			err "unknown option: $1"
			;;
		*) break ;;
		esac
	done

	need_cmd gh
	need_cmd jq

	search="is:pr is:open archived:false author:$author sort:updated-desc"
	for qualifier in "$@"; do
		search="$search $qualifier"
	done

	prs="$(gh api graphql --paginate -F q="$search" -f query="$QUERY" --jq "$DIGEST")" ||
		err "GitHub query failed for: $search"
	[ -n "$prs" ] || return 0

	printf '%s\n' "$prs" | while IFS= read -r line; do
		fields="$(printf '%s\n' "$line" | jq -r '[.ci.state, .url] | @tsv')" ||
			err "could not parse digest line: $line"
		state="${fields%%	*}"
		case "$state" in
		SUCCESS | NONE) printf '%s\n' "$line" ;;
		*) with_check_names "$line" "${fields#*	}" ;;
		esac
	done
}

main "$@" || exit 1
