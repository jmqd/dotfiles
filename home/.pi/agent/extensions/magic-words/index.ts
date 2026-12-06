import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import {
	CUSTOM_MAGIC_WORDS,
	registerMagicWords,
	type MagicKeywordRuntime,
	type MagicWordHighlightSpec,
	type MagicWordsExtensionHost,
} from "./core.ts";

// Internal omp subpaths used to register custom words with omp's live TUI
// gradient shimmer and prose-aware matcher. Keep the specifiers as string
// literals so omp's extension import rewriter resolves them to the live
// in-process modules, while catching errors if an upstream omp refactor
// moves or removes them.
async function loadOmpMagicKeywordRuntime(): Promise<MagicKeywordRuntime | undefined> {
	try {
		const [tuiModule, modesModule] = await Promise.all([
			import("@oh-my-pi/pi-tui/prompt/magic-keywords"),
			import("@oh-my-pi/pi-coding-agent/modes/magic-keywords"),
		]);
		if (
			typeof tuiModule.setMagicKeywords !== "function" ||
			!Array.isArray(modesModule.MAGIC_KEYWORDS)
		) {
			return undefined;
		}
		return {
			builtins: modesModule.MAGIC_KEYWORDS as readonly MagicWordHighlightSpec[],
			setMagicKeywords: tuiModule.setMagicKeywords as (
				keywords: readonly MagicWordHighlightSpec[],
			) => void,
			containsMagicKeyword:
				typeof tuiModule.containsMagicKeyword === "function"
					? (tuiModule.containsMagicKeyword as (text: string, word: string) => boolean)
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
