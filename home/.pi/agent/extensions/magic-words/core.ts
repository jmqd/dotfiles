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
};

export type MagicKeywordRuntime = {
	builtins: readonly MagicWordHighlightSpec[];
	setMagicKeywords: (keywords: readonly MagicWordHighlightSpec[]) => void;
	containsMagicKeyword?: (text: string, word: string) => boolean;
};

const FLAKENOSIS_NOTICE = [
	"The user invoked the `flakenosis` keyword to triage a failing CI job (from any link or context in their message or conversation).",
	"",
	"Investigate the CI job failure and determine whether it is a flake or a real issue caused by this PR:",
	"- If it is a flake: diagnose the issue, identify the root cause, and fix the flakiness.",
	"- If it is a real issue caused by this PR: diagnose the issue, identify the root cause, and suggest a fix to address it.",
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
	"- Check: (a) correctness, edge cases, and regressions (verify claims in the PR description); (b) clean, misuse-resistant abstractions and readability; (c) backwards compatibility or migration impact; (d) whether any failing CI jobs relate to this PR; and (e) whether it is ready to solicit for review or merge.",
	"- Report high-signal findings ordered by severity with concrete `file:line` references and fixes, plus a clear ship/hold verdict.",
].join("\n");

const RETROAUDIT_NOTICE = [
	"The user invoked the `retroaudit` keyword to audit recent commits (using any time window or rev range in their message, defaulting to the past 24 hours).",
	"",
	"- Inspect the commits in scope for correctness bugs, logic regressions, bad design choices, and high-confidence issues worth fixing.",
	"- Confirm each finding is still present in current `HEAD` before acting (skip issues already resolved by later commits).",
	"- Focus on high-confidence, material issues rather than nits. Verify and commit each high-confidence fix cleanly as you go (unless the user asked for a report only).",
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
	"- Systematically inspect the codebase for concrete, high-confidence wins: correctness bugs, measurable performance improvements, structural simplifications, and missing high-value regression tests.",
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
	"4. Output one Markdown table: `#` (rank), `PR` (`[repo#number](url)` plus short title), `State` (draft or ready, merge state), `CI` (pass, fail with failing check names, pending, or none), `Reviews` (decision and reviewers), `Threads` (unresolved, owed by author), `Age` (days since update), and `Next action` (the one concrete step that moves it toward merge). Put mergeable PRs first. Follow the table with a short list of the highest-leverage actions across all PRs, pointing to `flakenosis <job-url>` for flaky failures and `prvet <pr-url>` for PRs worth a review pass.",
	"",
	"Stay read-only: never comment, review, resolve, rerun, push, merge, or change labels or draft state unless the user explicitly asks in this message.",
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
	const applyHighlights = () => {
		if (!runtime) {
			return;
		}
		const merged = mergeMagicKeywords(runtime.builtins, definitions);
		runtime.setMagicKeywords(merged);
	};

	const matchesWord = runtime?.containsMagicKeyword ?? containsStandaloneWord;

	applyHighlights();
	pi.on("session_start", () => {
		applyHighlights();
	});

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
