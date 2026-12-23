import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import {
	CUSTOM_MAGIC_WORDS,
	containsStandaloneWord,
	formatMagicWordsTable,
	mergeMagicKeywords,
	registerMagicWords,
	type BeforeAgentStartEvent,
	type BeforeAgentStartResult,
	type MagicWordDefinition,
	type MagicWordHighlightSpec,
	type MagicWordsExtensionHost,
	type MagicWordsTableMessage,
} from "./core.ts";

function createFakeHost() {
	const sessionStartHandlers: Array<() => void | Promise<void>> = [];
	const beforeAgentStartHandlers: Array<
		(event: BeforeAgentStartEvent) => BeforeAgentStartResult | undefined
	> = [];
	const commands = new Map<
		string,
		{ description?: string; handler: (args: string) => void | Promise<void> }
	>();
	const sentMessages: Array<{
		message: MagicWordsTableMessage;
		options?: { triggerTurn?: boolean };
	}> = [];
	const busHandlers = new Map<string, Array<(data: unknown) => void>>();
	const busMessages: Array<{ channel: string; data: unknown }> = [];

	const host: MagicWordsExtensionHost = {
		on(event: string, handler: never) {
			if (event === "session_start") {
				sessionStartHandlers.push(handler);
				return;
			}
			if (event === "before_agent_start") {
				beforeAgentStartHandlers.push(handler);
				return;
			}
			throw new Error(`Unexpected event: ${event}`);
		},
		registerCommand(name, options) {
			commands.set(name, options);
		},
		sendMessage(message, options) {
			sentMessages.push({ message, options });
		},
		events: {
			on(channel, handler) {
				busHandlers.set(channel, [...(busHandlers.get(channel) ?? []), handler]);
			},
			emit(channel, data) {
				busMessages.push({ channel, data });
				for (const handler of busHandlers.get(channel) ?? []) {
					handler(data);
				}
			},
		},
	};

	return {
		host,
		commands,
		sentMessages,
		busMessages,
		async emitSessionStart() {
			for (const handler of sessionStartHandlers) {
				await handler();
			}
		},
		emitBeforeAgentStart(event: BeforeAgentStartEvent): BeforeAgentStartResult[] {
			const results: BeforeAgentStartResult[] = [];
			for (const handler of beforeAgentStartHandlers) {
				const result = handler(event);
				if (result) {
					results.push(result);
				}
			}
			return results;
		},
	};
}

test("matches standalone prose magic words and ignores code, paths, URLs, and identifiers", () => {
	assert.equal(
		containsStandaloneWord(
			"flakenosis https://github.com/org/repo/actions/runs/1/job/2?pr=3",
			"flakenosis",
		),
		true,
	);
	assert.equal(containsStandaloneWord("please run flakenosis, thanks", "flakenosis"), true);
	assert.equal(containsStandaloneWord("flakenosis?", "flakenosis"), true);
	assert.equal(containsStandaloneWord("flakenosis workflowz", "flakenosis"), true);

	assert.equal(containsStandaloneWord("run `flakenosis` in inline code", "flakenosis"), false);
	assert.equal(containsStandaloneWord("run ``flakenosis`` in double backticks", "flakenosis"), false);
	assert.equal(
		containsStandaloneWord("```txt\nflakenosis https://example.com\n```", "flakenosis"),
		false,
	);
	assert.equal(
		containsStandaloneWord("~~~\nflakenosis https://example.com\n~~~", "flakenosis"),
		false,
	);
	assert.equal(containsStandaloneWord("https://example.com/flakenosis", "flakenosis"), false);
	assert.equal(containsStandaloneWord("./flakenosis", "flakenosis"), false);
	assert.equal(containsStandaloneWord("my_flakenosis", "flakenosis"), false);
	assert.equal(containsStandaloneWord("flakenosis-run", "flakenosis"), false);
	assert.equal(containsStandaloneWord("mod::flakenosis", "flakenosis"), false);
	assert.equal(containsStandaloneWord("flakenosis.ts", "flakenosis"), false);
	assert.equal(containsStandaloneWord("flakenosis()", "flakenosis"), false);
	assert.equal(containsStandaloneWord("FLAKENOSIS", "flakenosis"), false);
});

test("matches prose outside fenced code blocks even when the same message also has code", () => {
	const prompt = [
		"```sh",
		"echo flakenosis",
		"```",
		"",
		"flakenosis https://github.com/org/repo/actions/runs/42/job/99",
	].join("\n");
	assert.equal(containsStandaloneWord(prompt, "flakenosis"), true);
});

test("merges built-in and custom magic keywords without duplicates", () => {
	const builtins: MagicWordHighlightSpec[] = [
		{ word: "ultrathink", hue: [0, 330] },
		{ word: "workflowz", hue: [30, 150] },
	];
	const custom: MagicWordHighlightSpec[] = [
		{ word: "workflowz", hue: [10, 20] },
		{ word: "flakenosis", hue: [335, 405], lightness: [58, 46] },
		{ word: "flakenosis", hue: [1, 2] },
	];

	const merged = mergeMagicKeywords(builtins, custom);
	assert.deepEqual(
		merged.map((entry) => entry.word),
		["ultrathink", "workflowz", "flakenosis"],
	);
	// Built-in definition wins on collision.
	assert.deepEqual(merged[1]?.hue, [30, 150]);
	assert.deepEqual(merged[2]?.hue, [335, 405]);
});

test("registers highlighter on load and again on session_start so InteractiveMode does not clobber it", async () => {
	const fake = createFakeHost();
	const registeredBatches: Array<readonly MagicWordHighlightSpec[]> = [];
	const builtins: MagicWordHighlightSpec[] = [{ word: "workflowz", hue: [30, 150] }];

	registerMagicWords(fake.host, CUSTOM_MAGIC_WORDS, {
		builtins,
		setMagicKeywords(keywords) {
			registeredBatches.push(keywords);
		},
	});

	assert.equal(registeredBatches.length, 1);
	assert.deepEqual(
		registeredBatches[0]?.map((entry) => entry.word),
		["workflowz", ...CUSTOM_MAGIC_WORDS.map((entry) => entry.word)],
	);

	await fake.emitSessionStart();
	assert.equal(registeredBatches.length, 2);
	assert.deepEqual(
		registeredBatches[1]?.map((entry) => entry.word),
		["workflowz", ...CUSTOM_MAGIC_WORDS.map((entry) => entry.word)],
	);
});

test("answers a magic-words:request from another extension with the merged word list", () => {
	const fake = createFakeHost();
	const builtins: MagicWordHighlightSpec[] = [
		{ word: "chillax", hue: [180, 235], lightness: [62, 45] },
	];
	registerMagicWords(fake.host, CUSTOM_MAGIC_WORDS, { builtins, setMagicKeywords() {} });
	fake.busMessages.length = 0;

	fake.host.events.emit("magic-words:request", undefined);
	const catalogs = fake.busMessages.filter((message) => message.channel === "magic-words:catalog");
	assert.equal(catalogs.length, 1);
	assert.deepEqual(catalogs[0]?.data, [
		{ word: "chillax", hue: [180, 235], lightness: [62, 45] },
		...CUSTOM_MAGIC_WORDS.map(({ word, hue, lightness }) =>
			lightness ? { word, hue: [...hue], lightness: [...lightness] } : { word, hue: [...hue] },
		),
	]);

	// Without omp's runtime the custom words are the whole list.
	const fallback = createFakeHost();
	registerMagicWords(fallback.host, CUSTOM_MAGIC_WORDS);
	assert.deepEqual(
		(fallback.busMessages.at(-1)?.data as MagicWordHighlightSpec[]).map((entry) => entry.word),
		CUSTOM_MAGIC_WORDS.map((entry) => entry.word),
	);
});

test("injects hidden user-attributed notice on before_agent_start when flakenosis matches", () => {
	const fake = createFakeHost();
	registerMagicWords(fake.host, CUSTOM_MAGIC_WORDS);

	const matched = fake.emitBeforeAgentStart({
		prompt: "flakenosis https://github.com/org/repo/actions/runs/1/job/2?pr=3",
	});
	assert.equal(matched.length, 1);
	assert.equal(matched[0]?.message.customType, "flakenosis-notice");
	assert.equal(matched[0]?.message.display, false);
	assert.equal(matched[0]?.message.attribution, "user");
	assert.match(matched[0]?.message.content ?? "", /flake/i);
	assert.match(matched[0]?.message.content ?? "", /fix the flakiness/i);
	assert.match(matched[0]?.message.content ?? "", /suggest a fix/i);

	assert.deepEqual(
		fake.emitBeforeAgentStart({ prompt: "normal prompt without the trigger" }),
		[],
	);
	assert.deepEqual(
		fake.emitBeforeAgentStart({ prompt: "mentioning `flakenosis` in code" }),
		[],
	);
	assert.deepEqual(
		fake.emitBeforeAgentStart({
			prompt: "flakenosis https://example.com",
			reason: "revive",
		}),
		[],
	);
});

test("supports multiple custom magic words in one prompt and prefers omp runtime matcher when provided", () => {
	const fake = createFakeHost();
	const definitions: MagicWordDefinition[] = [
		{
			id: "first",
			word: "firstword",
			hue: [10, 40],
			summary: "First summary",
			example: "firstword foo",
			notice: "First notice",
		},
		{
			id: "second",
			word: "secondword",
			hue: [60, 90],
			summary: "Second summary",
			example: "secondword bar",
			notice: "Second notice",
		},
	];
	const matcherCalls: Array<{ text: string; word: string }> = [];

	registerMagicWords(fake.host, definitions, {
		builtins: [],
		setMagicKeywords() {},
		containsMagicKeyword(text, word) {
			matcherCalls.push({ text, word });
			return text.includes(word);
		},
	});

	const results = fake.emitBeforeAgentStart({ prompt: "firstword and secondword" });
	assert.equal(matcherCalls.length, 2);
	assert.deepEqual(
		results.map((r) => r.message.customType),
		["first-notice", "second-notice"],
	);
});

test("every custom magic word triggers cleanly in prose, skips inline code, and has a unique hue range", () => {
	const expectedWords = [
		"flakenosis",
		"perfhunt",
		"netneg",
		"prvet",
		"retroaudit",
		"repomaid",
		"grugship",
		"testrigor",
		"tokenburn",
		"prtriage",
		"personareview",
		"writingreview",
		"changeclass",
	];
	assert.deepEqual(
		CUSTOM_MAGIC_WORDS.map((entry) => entry.word),
		expectedWords,
	);

	const builtinRanges: Array<readonly [number, number]> = [
		[0, 330],
		[30, 150],
		[150, 280],
		[180, 235],
		[300, 420],
	];
	const seenIds = new Set<string>();
	const seenWords = new Set<string>();
	const seenRanges = new Set<string>(builtinRanges.map(([a, b]) => `${a}:${b}`));

	const fake = createFakeHost();
	registerMagicWords(fake.host, CUSTOM_MAGIC_WORDS);

	for (const entry of CUSTOM_MAGIC_WORDS) {
		assert.equal(seenIds.has(entry.id), false, `Duplicate id: ${entry.id}`);
		assert.equal(seenWords.has(entry.word), false, `Duplicate word: ${entry.word}`);
		seenIds.add(entry.id);
		seenWords.add(entry.word);

		const rangeKey = `${entry.hue[0]}:${entry.hue[1]}`;
		assert.equal(seenRanges.has(rangeKey), false, `Duplicate hue range ${rangeKey} on ${entry.word}`);
		seenRanges.add(rangeKey);
		assert.ok(entry.notice.trim().length > 0, `Empty notice for ${entry.word}`);

		const matched = fake.emitBeforeAgentStart({ prompt: `${entry.word} src/engine` });
		assert.deepEqual(
			matched.map((r) => r.message.customType),
			[`${entry.id}-notice`],
		);
		assert.equal(matched[0]?.message.display, false);
		assert.equal(matched[0]?.message.attribution, "user");

		assert.deepEqual(
			fake.emitBeforeAgentStart({ prompt: `\`${entry.word}\` in code` }),
			[],
		);
	}

	const combined = fake.emitBeforeAgentStart({ prompt: "perfhunt and netneg src/solver" });
	assert.deepEqual(
		combined.map((r) => r.message.customType),
		["perfhunt-notice", "netneg-notice"],
	);
});

test("/magicwords command prints a context-excluded Markdown table matching home/.omp/MAGIC_WORDS.md", async () => {
	const fake = createFakeHost();
	registerMagicWords(fake.host, CUSTOM_MAGIC_WORDS);

	const command = fake.commands.get("magicwords");
	assert.ok(command, "/magicwords command should be registered");
	await command.handler("");

	assert.equal(fake.sentMessages.length, 1);
	const sent = fake.sentMessages[0];
	assert.equal(sent?.message.customType, "magic-words");
	assert.equal(sent?.message.display, true);
	assert.equal(sent?.message.excludeFromContext, true);
	assert.deepEqual(sent?.options, { triggerTurn: false });

	const table = formatMagicWordsTable(CUSTOM_MAGIC_WORDS);
	assert.equal(sent?.message.content, table);
	for (const entry of CUSTOM_MAGIC_WORDS) {
		assert.ok(table.includes(`| \`${entry.word}\` |`), `Missing ${entry.word} from table`);
	}

	const docPath = path.resolve(import.meta.dirname, "../../../../.omp/MAGIC_WORDS.md");
	const doc = await readFile(docPath, "utf8");
	assert.ok(
		doc.includes(table),
		"home/.omp/MAGIC_WORDS.md table should match formatMagicWordsTable(CUSTOM_MAGIC_WORDS)",
	);
});
