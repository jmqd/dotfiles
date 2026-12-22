import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import {
	CUSTOM_MAGIC_WORDS,
	registerMagicWords,
	type MagicKeywordRuntime,
	type MagicWordHighlightSpec,
	type MagicWordsExtensionHost,
} from "./core.ts";

/** The fields omp reads from an entry of its `MAGIC_KEYWORDS` table. */
type OmpMagicKeyword = MagicWordHighlightSpec & {
	id: string;
	requires: readonly string[];
	notice: () => string;
};

// omp has no public API for adding magic keywords. Its composer and transcript
// glow and its spellcheck exemption all read the live MAGIC_KEYWORDS table and
// the per-keyword toggles in cfgMagicKeyword, so custom words are added there.
// A composer decorator is not enough: typo marks hide it.
//
// Keep the specifiers as string literals so omp's extension import rewriter
// resolves them to the live in-process modules. If an omp refactor moves or
// removes them, the words lose their glow but still deliver their notices.
async function loadOmpMagicKeywordRuntime(): Promise<MagicKeywordRuntime | undefined> {
	try {
		const [tableModule, settingsModule, matcherModule] = await Promise.all([
			import("@oh-my-pi/pi-coding-agent/modes/magic-keywords"),
			import("@oh-my-pi/pi-coding-agent/modes/settings"),
			import("@oh-my-pi/pi-coding-agent/session/magic-keywords"),
		]);
		const table = tableModule.MAGIC_KEYWORDS as unknown as OmpMagicKeyword[];
		const toggles = settingsModule.cfgMagicKeyword as unknown as Record<string, unknown>;
		const enabled = settingsModule.cfgMagicKeywordsEnabled;
		if (!Array.isArray(table) || !toggles || !enabled) {
			return undefined;
		}
		return {
			builtins: [...table],
			setMagicKeywords(keywords) {
				for (const { word, hue, lightness } of keywords) {
					if (table.some((entry) => entry.word === word)) {
						continue;
					}
					const id = `magic-words:${word}`;
					// omp looks up the toggle of every table entry, so it must exist first.
					toggles[id] = enabled;
					table.push({
						id,
						word,
						hue,
						lightness,
						// No tool has this name, so omp never sends a second notice
						// next to the one registerMagicWords delivers.
						requires: ["magic-words:notice-sent-by-extension"],
						notice: () => "",
					});
				}
			},
			containsMagicKeyword:
				typeof matcherModule.containsMagicKeyword === "function"
					? (matcherModule.containsMagicKeyword as (text: string, word: string) => boolean)
					: undefined,
		};
	} catch {
		return undefined;
	}
}

export default async function magicWords(pi: ExtensionAPI): Promise<void> {
	const runtime = await loadOmpMagicKeywordRuntime();
	registerMagicWords(pi as unknown as MagicWordsExtensionHost, CUSTOM_MAGIC_WORDS, runtime);
}
