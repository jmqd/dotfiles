export type MagicWordHighlightSpec = {
	word: string;
	hue: readonly [number, number];
	lightness?: readonly [number, number];
};

export type MagicWordDefinition = MagicWordHighlightSpec & {
	id: string;
	summary: string;
	example: string;
	notice: string;
};

export type MagicWordNoticeMessage = {
	customType: string;
	content: string;
	display: false;
	attribution: "user";
};

export type MagicWordsTableMessage = {
	customType: "magic-words";
	content: string;
	display: true;
	excludeFromContext: true;
};

export type BeforeAgentStartEvent = {
	prompt: string;
	reason?: string;
};

export type BeforeAgentStartResult = {
	message: MagicWordNoticeMessage;
};

export type MagicWordsExtensionHost = {
	on(event: "session_start", handler: () => void | Promise<void>): void;
	on(
		event: "before_agent_start",
		handler: (event: BeforeAgentStartEvent) => BeforeAgentStartResult | undefined,
	): void;
	registerCommand(
		name: string,
		options: {
			description?: string;
			handler: (args: string) => void | Promise<void>;
		},
	): void;
	sendMessage(
		message: MagicWordsTableMessage,
		options?: { triggerTurn?: boolean },
	): void;
	/** omp's bus shared by every extension of a session. */
	events: {
		on(channel: string, handler: (data: unknown) => void): unknown;
		emit(channel: string, data: unknown): void;
	};
};

export type MagicKeywordRuntime = {
	builtins: readonly MagicWordHighlightSpec[];
	setMagicKeywords: (keywords: readonly MagicWordHighlightSpec[]) => void;
	containsMagicKeyword?: (text: string, word: string) => boolean;
};

const FLAKENOSIS_NOTICE = [
	"The user invoked the `flakenosis` keyword to triage a failing CI job (from any link or context in their message or conversation).",
	"",
	"Investigate the CI job failure, find its root cause, and decide whether it is a flake or a real issue caused by this PR:",
	"- If it is a flake, fix the flakiness.",
	"- If this PR caused it, suggest a fix.",
].join("\n");

const PERFHUNT_NOTICE = [
	"The user invoked the `perfhunt` keyword for a deep performance engineering pass (scoped to any path, subsystem, or workload they named, otherwise the hot paths of this repository).",
	"",
	"- Consult `~/src/dotfiles/skills/performance-rules.md` and (for Rust code) `~/src/dotfiles/skills/rust-performance-rules.md` when present, and cite rule IDs where they apply.",
	"- Ground findings in profiling, benchmarks, or concrete hot-path analysis before optimizing. Prioritize structural, measurable wins (20%+ or order-of-magnitude): eliminating work, allocations/copies, data layout/cache misses, hot-path I/O, algorithms, and SIMD/parallelism where warranted.",
	"- Compare each change against an unchanged baseline and verify behavior stays intact. Rank findings clearly; if implementing fixes, commit each verified improvement cleanly on its own.",
].join("\n");

const NETNEG_NOTICE = [
	"The user invoked the `netneg` keyword for a strict net-negative cleanup pass (scoped to any path, branch, or commit range they named, otherwise the current changes or repository).",
	"",
	"Focus on behavior-preserving changes that reduce lines of code and cognitive load:",
	"1. Duplication, dead code, and single-use or needless abstractions.",
	"2. Inefficient or convoluted logic where a simpler direct form exists.",
	"3. Non-essential comments (keep doc comments and comments that explain why, invariants, or failure contracts; remove narration, restatements, and commented-out code).",
	"4. Sprawling code, leaky abstractions, and layering violations that can be replaced with simpler abstractions that map to reality.",
	"",
	"Keep checks and tests green. Aim for a net reduction in LOC and commit each clean simplification as you go (or report findings first if the user only asked for a review).",
].join("\n");

const PRVET_NOTICE = [
	"The user invoked the `prvet` keyword for a local-only PR code review and ship-readiness check (for the linked or numbered PR, or the current branch if none is named).",
	"",
	"- Inspect the real diff and surrounding code locally. Do not post, reply to, approve, or comment on GitHub.",
	"- Check: (a) correctness, edge cases, and regressions (verify claims in the PR description); (b) clean, misuse-resistant abstractions and readability; (c) backwards compatibility or migration impact; (d) whether any failing CI jobs relate to this PR; and (e) whether it is ready for review or merge.",
	"- Report high-signal findings ordered by severity with concrete `file:line` references and fixes, plus a clear ship/hold verdict.",
].join("\n");

const RETROAUDIT_NOTICE = [
	"The user invoked the `retroaudit` keyword to audit recent commits (using any time window or rev range in their message, defaulting to the past 24 hours).",
	"",
	"- Inspect the commits in scope for correctness bugs, logic regressions, and bad design choices.",
	"- Confirm each finding is still present in current `HEAD` before acting (skip issues already resolved by later commits).",
	"- Focus on high-confidence, material issues rather than nits. Verify and commit each fix cleanly as you go (unless the user asked for a report only).",
].join("\n");

const REPOMAID_NOTICE = [
	"The user invoked the `repomaid` keyword for a repository maintenance and hygiene sweep.",
	"",
	"- Audit for security issues and vulnerabilities, outdated dependencies/packages/lockfiles/toolchains, stale overrides or obsolete workarounds that can be removed, and build/dev-tool/lint improvements.",
	"- Verify each high-confidence update or fix works (builds and tests pass) and commit changes one by one as you go. Report risky or breaking upgrades as recommendations instead of forcing them.",
].join("\n");

const GRUGSHIP_NOTICE = [
	"The user invoked the `grugship` keyword to prepare and ship this work as a clean draft PR.",
	"",
	"- First do a final sweep for readability, simplicity, unnecessary comments, and green checks/tests.",
	"- Organize changes into clean, logical commits on a feature branch (do not push directly to main/master).",
	"- Push the feature branch and open a draft PR with a short, plain-English, technical, empirical title and description (concrete facts or tables when measured, no fluff or hype). Follow any repo PR template and any extra branch or label instructions the user gave.",
].join("\n");

const TESTRIGOR_NOTICE = [
	"The user invoked the `testrigor` keyword to raise test rigor and signal (scoped to any path, diff, or subsystem the user named, otherwise the changes in progress).",
	"",
	"Cover whichever angle fits the user's prompt (or both if unspecified):",
	"- Strengthening coverage: identify high-value behavioral tests, edge-case/gap tests, property tests, or fuzz/invariant tests driven through the outermost fast deterministic interface.",
	"- Culling low-value tests: flag or remove tautological, redundant, or implementation-coupled tests that pin internal helpers, mock call order, or incidental formatting, aiming for the smallest suite that thoroughly proves behavior.",
].join("\n");

const TOKENBURN_NOTICE = [
	"The user invoked the `tokenburn` keyword for a thorough autonomous sweep aimed at high-confidence, high-value improvements across this repository (or any focus area or budget the user gave).",
	"",
	"- Inspect the codebase for correctness bugs, measurable performance improvements, structural simplifications, and missing high-value regression tests.",
	"- Prioritize strictly by impact and confidence; skip speculative refactors, churn, or low-signal nits.",
	"- Verify every fix with the relevant tests and checks, and make one clean, focused commit per verified improvement as you go.",
].join("\n");

const PRTRIAGE_NOTICE = [
	"The user invoked the `prtriage` keyword for a read-only triage of their open and draft pull requests, ranked by how close each is to merging.",
	"",
	"Scope: map the words around the keyword to GitHub search qualifiers. `<name> org` -> `org:<name>`; `<owner>/<repo>` -> `repo:<owner>/<repo>`; `<name> repo` without an owner -> run unfiltered and keep PRs whose repo name is `<name>` (list the matching owners if more than one repo has that name); `drafts` -> `draft:true`; `ready` -> `draft:false`; another person's login -> `--author <login>`. No clause means every open PR you authored.",
	"",
	"1. Fetch: run `~/src/dotfiles/bin/pr-triage.sh [--author LOGIN] [QUALIFIER...]` (see `--help`). It prints one JSON object per PR with draft, merge state, review decision, unresolved threads, and failing or pending check names. Use `gh` only for detail the digest lacks; if the script is missing, collect the same fields with `gh api graphql`.",
	"2. Dig only where the next action is unclear: read unresolved threads with `threads.awaitingAuthor > 0` and any `CHANGES_REQUESTED` review to summarize what is asked in a few words, and skim failing check logs to label each failure as caused by the PR, likely flaky, or broken on the base branch. A `cancel` bucket usually means a superseded or fail-fast run, not a PR-caused failure; judge it by its sibling failures. Say `unknown` instead of guessing. A `mergeable` of `UNKNOWN` means GitHub has not computed it yet; refetch that PR once, then report it as unknown.",
	"3. Rank by distance to merge, then by fewest remaining actions, then smallest diff, then repo and number:",
	"   1. Ready to merge: not a draft, `mergeState` `CLEAN`, CI green, approved or no review required, no unresolved threads.",
	"   2. Waiting on reviewers: green and conflict-free, nothing owed by the author.",
	"   3. Small follow-ups: `BEHIND`, unresolved threads, changes requested, or a flaky or unrelated CI failure.",
	"   4. Blocked: merge conflicts (`DIRTY`) or a CI failure caused by the PR.",
	"   5. Drafts: rank them among themselves by the same rules.",
	"4. Output one Markdown table: `#` (rank), `PR` (`[repo#number](url)` plus short title), `State` (draft or ready, merge state), `CI` (pass, fail with failing check names, pending, or none), `Reviews` (decision and reviewers), `Threads` (unresolved, owed by author), `Age` (days since update), and `Next action` (the one concrete step that moves it toward merge). Follow the table with a short list of the highest-leverage actions across all PRs, pointing to `flakenosis <job-url>` for flaky failures and `prvet <pr-url>` for PRs worth a review pass.",
	"",
	"Stay read-only: never comment, review, resolve, rerun, push, merge, or change labels or draft state unless the user explicitly asks in this message.",
].join("\n");

const PERSONAREVIEW_NOTICE = [
	"The user invoked the `personareview` keyword for a multi-agent persona review of a change, merged into one ordered, coherent set of suggested changes.",
	"",
	"Scope: a PR the user gave (a URL, `#N`, `pr-N`, or a bare number), else any path, commit, or range they named, else the local work in progress. For a PR, read its description with `gh pr view` and verify its claims, and review code at the PR head, not the current checkout. If a worktree in `git worktree list` already has the PR's head branch checked out, use it and never pull, reset, or fast-forward it: when it is clean and its `HEAD` equals `gh pr view <N> --json headRefOid`, take the diff from `gh pr diff <N>`; otherwise say how it differs and take the diff from that worktree (`git diff $(git merge-base <base> HEAD)`, which includes uncommitted work), so the diff and the code describe one tree. Otherwise run `git worktree add --detach <tmpdir>`, then `gh pr checkout <N> --detach` inside it, and take the diff from `gh pr diff <N>`. Give every persona the worktree path. For local work, use the refs you have and do not fetch: on a feature branch, everything since its merge base with the default branch (`origin/HEAD`, else `main` or `master`), plus uncommitted and untracked files; on the default branch, unpushed commits plus uncommitted work, else the last commit. State the scope, the commit reviewed, and the file count.",
	"",
	"1. Review: launch one read-only subagent per persona, all in one parallel batch. Give each the scope, how to read it, and its lens. Each reads the diff and the surrounding code (callers, data shapes, tests), stays in its lens, and returns findings with `file:line`, the problem, a concrete fix, severity, and high or medium confidence, or says it found nothing. No edits.",
	"   - Linus Torvalds: good taste, special cases removed by better data structures, regressions, never breaking users.",
	"   - Jeff Dean: system design at scale, back-of-envelope costs, latency and tail behavior, batching, fan-out.",
	"   - Sanjay Ghemawat: small, precise interfaces, durability and concurrency correctness, code that reads like the design.",
	"   - Rob Pike: simplicity and clarity, data over code, abstractions that do not earn their keep.",
	"   - Russ Cox: API and compatibility contracts, dependencies and supply chain, worst-case algorithmic behavior.",
	"   - Bryan Cantrill: failure modes, debuggability and observability, errors that preserve root cause, production operability.",
	"   - D. Richard Hipp: test rigor (branch coverage, fuzzing, invariants, assertions), long-term maintenance, stable formats, minimal dependencies.",
	"   - A Rust expert: ownership, lifetimes, `unsafe` soundness, error types, the Rust API Guidelines, clippy. With no Rust in scope, review the change's main language idioms instead and say so.",
	"   - A performance expert: hot paths, allocations and copies, complexity, data layout and cache behavior, I/O, measured before and after.",
	"   - Mike Burrows: concurrency and distributed correctness, races, ordering and consistency, locking, edge cases in core algorithms.",
	"   - A naming expert: accurate, simple, expressive names for types, variables, functions, modules, and other identifiers; names that match what the thing is and does, consistent vocabulary, no misleading or vague names.",
	"2. Merge: check every finding against the code yourself before keeping it. Drop what you cannot confirm, nits, and style preferences the repository's conventions contradict. Collapse duplicates and record which personas raised each. Keep a single-persona finding only if you confirm it; agreement across personas raises confidence but is not proof.",
	"3. Synthesize in a second pass: treat the findings as constraints on one design, not a list of patches. Where personas pull against each other (performance versus simplicity, compatibility versus cleanup), pick the approach that satisfies the most concerns and name the trade-off. Fold overlapping fixes into one change, drop fixes a deeper change makes moot, and order the result so each change builds on the ones before it.",
	"4. Report: the scope and any persona whose review failed; then an ordered list of high-confidence changes, most important first, each with what to change, where (`file:line`), why, the concerns it resolves, and the personas behind it; then the tensions you resolved and how; then, briefly, medium-confidence or disputed findings you left out and why.",
	"",
	"Unless the user asked you to apply the changes, stay review-only and offer to apply them in the reported order. Keep the PR worktree until they answer; if they decline, remove a worktree you created with `git worktree remove`. When applying to a PR in a worktree you created, first run `gh pr checkout <N>` without `--detach` inside it, which moves it onto the PR's local branch at the same head; edit and commit only in the PR's worktree, and keep it. Follow the reported order, verify each change with the repository's relevant checks, and commit each coherent change on its own following the repository's commit conventions. Report the branch, worktree path, and commits. Do not push, comment on, or post to GitHub unless the user asks.",
].join("\n");

const WRITINGREVIEW_NOTICE = [
	"The user invoked the `writingreview` keyword for a multi-agent persona review of their writing, merged into one ordered, coherent set of suggested edits.",
	"",
	"Scope: text the user pasted in this message, else the files or paths they named, else a PR they gave (its description plus the prose in its diff: docs, comments, commit messages), else the prose in the local work in progress (uncommitted and unpushed changes to docs, comments, and commit messages). For a PR, read `gh pr view <N>` and `gh pr diff <N>`; do not `git fetch` or check anything out. State the scope, the intended reader if the text or user says, and the word count.",
	"",
	"1. Review: launch one read-only subagent per persona, all in one parallel batch. Give each the full text (or its paths), the intended reader, and its lens. Each stays in its lens and returns findings that quote the exact passage (with `file:line` when there is one), name the problem, give a concrete rewrite, and rate severity and high or medium confidence, or says it found nothing. Judge by the persona's stated rules, not an imitation of their voice. No edits.",
	"   - George Orwell: plain, honest words. Cut words that add nothing; prefer the short everyday word to jargon or a long word; use the active voice; replace stale metaphors and stock phrases; flag vague language that hides a weak or missing claim.",
	"   - Joseph M. Williams: sentence structure. Make the actors the subjects and the actions the verbs (turn nominalizations back into verbs); put old information before new; put the important point at the end of the sentence, where it gets stress; keep subjects short and close to their verbs; state each paragraph's and the document's point early; keep topic strings consistent so the text coheres.",
	"   - Steven Pinker: the curse of knowledge. Find undefined terms and acronyms, skipped steps, and abstractions with no concrete example; flag excessive hedging, signposting, and metadiscourse; check that the text shows the reader something they can see and that the argument flows from paragraph to paragraph.",
	"   - Brian Kernighan: technical clarity and correctness. Check that names, commands, flags, code samples, paths, numbers, and units are accurate and consistent (verify against the code or `--help` without side effects); that examples are small, correct, and the simplest that teach the point; that one term means one thing throughout; and that the structure and headings match how a reader will use the text. Flag cleverness that costs clarity.",
	"   - Dan Luu: evidence. Every claim should be measured, cited, or labeled as inference or opinion. Flag generalizations stated as laws, missing trade-offs and counterexamples, numbers without source or conditions, anecdotes presented as data, and claims the text implies were checked but were not.",
	"2. Merge: check every finding against the text yourself before keeping it. Drop what you cannot confirm, nits, and preferences that contradict the user's own writing rules or the repository's conventions. Never change a technical fact or the author's meaning without confirming it. Collapse duplicates and record which personas raised each.",
	"3. Synthesize in a second pass: treat the findings as constraints on one revision, not a list of patches. Where personas pull against each other (Orwell's brevity versus Pinker's added example, Luu's caveats versus a clear assertion), pick the edit that satisfies the most concerns and name the trade-off. Fold overlapping edits into one, drop edits a larger restructuring makes moot, and order the result from structure (point, order, sections) down to sentences and words.",
	"4. Report: the scope and any persona whose review failed; then an ordered list of high-confidence edits, most important first, each with where (quoted passage or `file:line`), before and after, why, and the personas behind it; then the tensions you resolved and how; then, briefly, medium-confidence or disputed findings you left out and why. For pasted text, end with the full revised text in one fenced code block, tagged `markdown` for documents, PR or issue text, and other coding-related writing, else `text` with no Markdown.",
	"",
	"Unless the user asked you to apply the edits, stay review-only and offer to apply them in the reported order. When applying to files, keep the author's voice and meaning, run the repository's relevant checks (for example, Markdown lint or doc tests), and commit following the repository's commit conventions. Do not push, comment on, or edit anything on GitHub unless the user asks.",
].join("\n");

const CHANGECLASS_NOTICE = [
	"The user invoked the `changeclass` keyword to classify a change and rank it High, Medium or Low.",
	"",
	"Scope: each PR the user gave (a URL, `#N`, or a bare number), else the commit, range, or path they named, else the current branch against its merge base with the default branch, plus uncommitted work. For a PR, read `gh pr view <N>` and `gh pr diff <N>`; do not `git fetch` or check anything out.",
	"",
	"1. Read `~/src/dotfiles/skills/change-classification.md` and apply it exactly: its classes, the order of its groups, and its rank rule. If the file is missing, say so and ask where it is; do not invent classes.",
	"2. Classify from the diff and the code around it, not from the title or description. Name one primary class (with its kind, when the class has kinds), the secondary classes, and the commit verb of the primary class. When the guide says the change is two changes, say which files or commits belong to each part.",
	"3. Rate visibility, impact, severity, and risk, each with one line of evidence (`file:line`, or a fact from the diff or the PR). Mark a rating you could not settle the way the guide says. Derive the rank from the guide's rule and name the line of the rule that decided it.",
	"4. Report in the guide's format: one block for one change, one table row per change for several. When the title's verb contradicts the class, add one sentence that says so and gives a subject line that fits.",
	"",
	"Stay read-only: never edit, retitle, label, comment on, or push anything unless the user asks in this message.",
].join("\n");

// Table of custom magic words. Each entry gets animated gradient highlighting
// in omp's TUI and injects a hidden notice before the agent turn starts.
// Built-in omp hue ranges for reference:
//   ultrathink [0, 330], workflowz [30, 150], orchestrate [150, 280],
//   chillax [180, 235] (lightness [62, 45]), jevify [300, 420].
export const CUSTOM_MAGIC_WORDS: readonly MagicWordDefinition[] = [
	{
		id: "flakenosis",
		word: "flakenosis",
		// Ruby-crimson -> fiery coral -> warm amber.
		hue: [335, 405],
		lightness: [58, 46],
		summary: "Triage failing CI job: fix if flake, suggest fix if PR bug",
		example: "flakenosis <ci-job-url>",
		notice: FLAKENOSIS_NOTICE,
	},
	{
		id: "perfhunt",
		word: "perfhunt",
		// Gold -> chartreuse -> electric lime.
		hue: [52, 112],
		lightness: [50, 42],
		summary: "Deep perf pass via dotfiles rules; measure first, big wins",
		example: "perfhunt src/solver",
		notice: PERFHUNT_NOTICE,
	},
	{
		id: "netneg",
		word: "netneg",
		// Surgical teal -> deep cyan.
		hue: [168, 208],
		lightness: [50, 38],
		summary: "Net-negative LOC pass: cut dupes, fluff comments, bloat",
		example: "netneg src/engine",
		notice: NETNEG_NOTICE,
	},
	{
		id: "prvet",
		word: "prvet",
		// Cobalt -> royal blue.
		hue: [214, 258],
		lightness: [56, 44],
		summary: "Local-only PR review and ship verdict (never posts)",
		example: "prvet <pr-url>",
		notice: PRVET_NOTICE,
	},
	{
		id: "retroaudit",
		word: "retroaudit",
		// Indigo -> amethyst violet.
		hue: [262, 304],
		lightness: [58, 46],
		summary: "Audit recent commits (24h), verify in `HEAD`, commit fixes",
		example: "retroaudit 3d",
		notice: RETROAUDIT_NOTICE,
	},
	{
		id: "repomaid",
		word: "repomaid",
		// Fresh emerald -> jade.
		hue: [122, 166],
		lightness: [48, 38],
		summary: "Repo hygiene: security, deps, stale overrides, lint 1-by-1",
		example: "repomaid workflowz",
		notice: REPOMAID_NOTICE,
	},
	{
		id: "grugship",
		word: "grugship",
		// Vermilion -> tangerine -> warm gold.
		hue: [14, 46],
		lightness: [56, 44],
		summary: "Final sweep, logical commits, push branch, open draft PR",
		example: "grugship",
		notice: GRUGSHIP_NOTICE,
	},
	{
		id: "testrigor",
		word: "testrigor",
		// Orchid magenta -> berry rose.
		hue: [306, 344],
		lightness: [56, 44],
		summary: "Add behavioral/fuzz/gap tests or cut low-value tests",
		example: "testrigor src/parser",
		notice: TESTRIGOR_NOTICE,
	},
	{
		id: "tokenburn",
		word: "tokenburn",
		// Electric cyan -> violet -> hot magenta.
		hue: [195, 325],
		lightness: [56, 46],
		summary: "Autonomous sweep for high-confidence bugs, perf, cleanups",
		example: "tokenburn workflowz",
		notice: TOKENBURN_NOTICE,
	},
	{
		id: "prtriage",
		word: "prtriage",
		// Traffic light: red -> amber -> green, like the ranking it produces.
		hue: [0, 120],
		lightness: [56, 44],
		summary: "Rank open/draft PRs by mergeability: CI, reviews, next steps",
		example: "prtriage tursodatabase org",
		notice: PRTRIAGE_NOTICE,
	},
	{
		id: "personareview",
		word: "personareview",
		// Violet -> magenta -> amber: many voices, one verdict.
		hue: [270, 390],
		lightness: [58, 46],
		summary: "Eleven-persona parallel review merged into one ordered plan",
		example: "personareview <pr-url>",
		notice: PERSONAREVIEW_NOTICE,
	},
	{
		id: "writingreview",
		word: "writingreview",
		// Sepia ink -> aged parchment gold.
		hue: [22, 58],
		lightness: [50, 38],
		summary: "Five-writer prose review merged into one ordered edit plan",
		example: "writingreview docs/README.md",
		notice: WRITINGREVIEW_NOTICE,
	},
	{
		id: "changeclass",
		word: "changeclass",
		// Teal -> azure -> indigo: labelled bins on a shelf.
		hue: [176, 268],
		lightness: [56, 44],
		summary: "Classify a change and rank it High/Med/Low via the guide",
		example: "changeclass <pr-url>",
		notice: CHANGECLASS_NOTICE,
	},
];

// Mirrors omp's standalone prose boundary rules so the fallback matcher stays
// consistent when omp's internal magic-keywords module is unavailable.
const PREFIX_BOUNDARY = String.raw`(?<![\p{L}\p{N}_./\\-])(?<!::)`;
const SUFFIX_BOUNDARY = String.raw`(?![\p{L}\p{N}_/\\-])(?!\.[\p{L}\p{N}_-])(?!\()`;

const patternCache = new Map<string, RegExp>();

function wordPattern(word: string): RegExp {
	let pattern = patternCache.get(word);
	if (!pattern) {
		const escaped = word.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
		pattern = new RegExp(`${PREFIX_BOUNDARY}${escaped}${SUFFIX_BOUNDARY}`, "u");
		patternCache.set(word, pattern);
	}
	return pattern;
}

/** Replaces fenced code blocks and inline code spans with spaces while preserving line structure. */
export function maskCodeSpans(text: string): string {
	const lines = text.split("\n");
	const maskedLines: string[] = [];
	let activeFence: { char: "`" | "~"; length: number } | undefined;

	for (const line of lines) {
		if (activeFence) {
			const closeMatch = /^\s{0,3}(`{3,}|~{3,})\s*$/.exec(line);
			if (closeMatch) {
				const fence = closeMatch[1] ?? "";
				if (fence[0] === activeFence.char && fence.length >= activeFence.length) {
					activeFence = undefined;
				}
			}
			maskedLines.push(" ".repeat(line.length));
			continue;
		}

		const openMatch = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
		if (openMatch) {
			const fence = openMatch[1] ?? "";
			const char = fence[0] === "~" ? "~" : "`";
			const rest = line.slice(openMatch[0].length);
			// Backtick info strings may not contain backticks (CommonMark).
			if (char === "~" || !rest.includes("`")) {
				activeFence = { char, length: fence.length };
				maskedLines.push(" ".repeat(line.length));
				continue;
			}
		}

		maskedLines.push(maskInlineCode(line));
	}

	return maskedLines.join("\n");
}

function maskInlineCode(line: string): string {
	if (!line.includes("`")) {
		return line;
	}
	let out = "";
	let index = 0;
	while (index < line.length) {
		if (line[index] !== "`") {
			out += line[index];
			index++;
			continue;
		}
		let runEnd = index;
		while (runEnd < line.length && line[runEnd] === "`") {
			runEnd++;
		}
		const tickCount = runEnd - index;
		const closeIndex = findClosingBackticks(line, runEnd, tickCount);
		if (closeIndex === -1) {
			out += line.slice(index, runEnd);
			index = runEnd;
			continue;
		}
		const spanEnd = closeIndex + tickCount;
		out += " ".repeat(spanEnd - index);
		index = spanEnd;
	}
	return out;
}

function findClosingBackticks(line: string, start: number, tickCount: number): number {
	let index = start;
	while (index < line.length) {
		if (line[index] !== "`") {
			index++;
			continue;
		}
		let runEnd = index;
		while (runEnd < line.length && line[runEnd] === "`") {
			runEnd++;
		}
		if (runEnd - index === tickCount) {
			return index;
		}
		index = runEnd;
	}
	return -1;
}

export function containsStandaloneWord(text: string, word: string): boolean {
	if (!text.includes(word)) {
		return false;
	}
	return wordPattern(word).test(maskCodeSpans(text));
}

export function mergeMagicKeywords(
	builtins: readonly MagicWordHighlightSpec[],
	custom: readonly MagicWordHighlightSpec[],
): MagicWordHighlightSpec[] {
	const merged: MagicWordHighlightSpec[] = [];
	const seen = new Set<string>();
	for (const entry of [...builtins, ...custom]) {
		if (seen.has(entry.word)) {
			continue;
		}
		seen.add(entry.word);
		merged.push(entry);
	}
	return merged;
}

export function buildNoticeForWord(definition: MagicWordDefinition): BeforeAgentStartResult {
	return {
		message: {
			customType: `${definition.id}-notice`,
			content: definition.notice,
			display: false,
			attribution: "user",
		},
	};
}

function escapeTableCell(value: string): string {
	return value.replaceAll("|", "\\|");
}

export function formatMagicWordsTable(
	definitions: readonly MagicWordDefinition[] = CUSTOM_MAGIC_WORDS,
): string {
	const header = ["| Word | What it does | Example |", "| :--- | :--- | :--- |"];
	const rows = definitions.map(
		(def) =>
			`| \`${escapeTableCell(def.word)}\` | ${escapeTableCell(def.summary)} | \`${escapeTableCell(def.example)}\` |`,
	);
	return [...header, ...rows].join("\n");
}

export function registerMagicWords(
	pi: MagicWordsExtensionHost,
	definitions: readonly MagicWordDefinition[] = CUSTOM_MAGIC_WORDS,
	runtime?: MagicKeywordRuntime,
): void {
	const highlights = runtime ? mergeMagicKeywords(runtime.builtins, definitions) : definitions;
	const applyHighlights = () => {
		if (!runtime) {
			return;
		}
		runtime.setMagicKeywords(highlights);
	};
	// Other extensions (Switchboard) draw the same words. They may load before
	// or after this one, so the list goes out at load, at session start, and
	// whenever one asks with `magic-words:request`.
	const announce = () => {
		pi.events.emit(
			"magic-words:catalog",
			highlights.map(({ word, hue, lightness }) =>
				lightness ? { word, hue: [...hue], lightness: [...lightness] } : { word, hue: [...hue] },
			),
		);
	};

	const matchesWord = runtime?.containsMagicKeyword ?? containsStandaloneWord;

	applyHighlights();
	announce();
	pi.on("session_start", () => {
		applyHighlights();
		announce();
	});
	pi.events.on("magic-words:request", announce);

	pi.registerCommand("magicwords", {
		description: "Print a table of all custom magic words",
		handler: () => {
			pi.sendMessage(
				{
					customType: "magic-words",
					content: formatMagicWordsTable(definitions),
					display: true,
					excludeFromContext: true,
				},
				{ triggerTurn: false },
			);
		},
	});

	for (const definition of definitions) {
		pi.on("before_agent_start", (event) => {
			if (event.reason === "revive" || typeof event.prompt !== "string") {
				return undefined;
			}
			if (!matchesWord(event.prompt, definition.word)) {
				return undefined;
			}
			return buildNoticeForWord(definition);
		});
	}
}
