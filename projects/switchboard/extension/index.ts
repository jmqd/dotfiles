import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";
import { createConnection, type Socket } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";

// This module runs in omp's Bun runtime, once per session. The switchboard
// daemon reads transcripts by itself; only this extension can type into its
// running session, stop a turn, and show text that is not in the transcript
// yet. The frames are described in the daemon's src/links.rs.

/** UTF-16 units of unfinished text sent; the page shows the end of a long message. */
const MAX_PARTIAL = 8000;
/**
 * Maximum UTF-16 units accepted in a prompt command from the daemon.
 * The daemon checks 32,000 Unicode scalar values (up to 64,000 UTF-16 units)
 * before `@`-mention expansion appends graph context blocks, so the bridge
 * permits expanded payloads up to the framing budget.
 */
const MAX_PROMPT = 192_000;
/** Maximum length of one incoming newline-delimited frame (`LINE_BYTES` in src/links.rs). */
const MAX_LINE = 256_000;
/** Maximum UTF-8 bytes of a `/link` pin target (`MAX_URL_LEN` in src/actions.rs). */
const MAX_PIN_TARGET = 4096;
/** Most commands one catalog lists (`MAX_COMMANDS` in src/control.rs). */
const MAX_COMMANDS = 512;
/** Longest command name the daemon keeps (`MAX_NAME` in src/control.rs). */
const MAX_COMMAND_NAME = 64;
/** UTF-16 units of a command description sent; the page shows one line of it. */
const MAX_DESCRIPTION = 300;
/** Most magic words one catalog lists (`MAX_MAGIC_WORDS` in src/control.rs). */
const MAX_MAGIC_WORDS = 128;
/** Milliseconds between readings of the command list, which changes only when omp loads commands. */
const CATALOG_EVERY = 5000;
/** UTF-8 bytes one catalog frame may take, well under the daemon's 256 KiB line (`LINE_BYTES` in src/links.rs). */
const CATALOG_BYTES = 192 * 1024;
const THINKING_LEVELS: Record<string, true> = {
  off: true, minimal: true, low: true, medium: true, high: true, xhigh: true, max: true, auto: true,
};
const MAGIC_WORD = /^[a-z0-9]{1,64}$/;
const GITHUB_SHORTHAND = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#0*[1-9]\d*$/;

type MagicWord = { word: string; hue: [number, number]; lightness?: [number, number] };

type ModeRequest =
  | { mode: "plan"; action: "enter" | "exit" }
  | { mode: "goal"; action: "enter"; objective: string }
  | { mode: "goal"; action: "pause" | "resume" | "drop" };

function isValidPinTarget(target: string): boolean {
  if (!target || Buffer.byteLength(target, "utf8") > MAX_PIN_TARGET) return false;
  if (/[\s\x00-\x1f\x7f]/.test(target)) return false;
  if (GITHUB_SHORTHAND.test(target)) return true;
  const rest = target.startsWith("https://")
    ? target.slice("https://".length)
    : target.startsWith("slack://")
      ? target.slice("slack://".length)
      : undefined;
  if (rest === undefined) return false;
  const authority = rest.split(/[/?#]/, 1)[0] ?? "";
  return authority.length > 0 && !authority.startsWith("-");
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

// The daemon parses frames into Rust strings and hangs up on half a surrogate
// pair, so a cut must not leave one.
function tail(text: string): string {
  if (text.length <= MAX_PARTIAL) return text.toWellFormed();
  const start = text.length - MAX_PARTIAL;
  const first = text.charCodeAt(start);
  return text.slice(first >= 0xdc00 && first <= 0xdfff ? start + 1 : start).toWellFormed();
}

/** What a message by `role` says, without its thinking and tool calls. */
function messageText(value: unknown, role: "assistant" | "user"): string | undefined {
  const message = record(value);
  if (message?.role !== role) return;
  const content = message.content;
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .map(record)
    .filter(block => block?.type === "text" && typeof block.text === "string")
    .map(block => block!.text as string)
    .join("\n");
}

/** A follow-up as the page lists it while it waits. */
function listed(text: string): string {
  return text.trim().slice(0, 120).toWellFormed();
}

/** Text the daemon sent in a control: `what` names it in the error. */
function required(value: unknown, what: string): string {
  if (typeof value !== "string" || !value.trim() || value.length > MAX_PROMPT) {
    throw new Error(`${what} holds 1 to ${MAX_PROMPT} characters`);
  }
  return value;
}

function modeRequest(control: Record<string, unknown>): ModeRequest {
  const { mode, op } = control;
  if (mode === "plan" && (op === "enter" || op === "exit")) return { mode, action: op };
  if (mode === "goal" && op === "enter") {
    return { mode, action: op, objective: required(control.objective, "A goal objective").trim() };
  }
  if (mode === "goal" && (op === "pause" || op === "resume" || op === "drop")) return { mode, action: op };
  throw new Error("Unknown mode change");
}

function pair(value: unknown): [number, number] | undefined {
  return Array.isArray(value) && value.length === 2 && value.every(Number.isFinite)
    ? [value[0] as number, value[1] as number]
    : undefined;
}

/**
 * The magic words the magic-words extension announced, or undefined when
 * `value` is not a list. Entries the daemon would refuse are left out.
 */
function magicWordsFrom(value: unknown): MagicWord[] | undefined {
  if (!Array.isArray(value)) return;
  const words: MagicWord[] = [];
  for (const item of value) {
    if (words.length === MAX_MAGIC_WORDS) break;
    const entry = record(item);
    const hue = pair(entry?.hue);
    if (typeof entry?.word !== "string" || !MAGIC_WORD.test(entry.word) || !hue) continue;
    if (entry.lightness === undefined) {
      words.push({ word: entry.word, hue });
      continue;
    }
    const lightness = pair(entry.lightness);
    if (lightness) words.push({ word: entry.word, hue, lightness });
  }
  return words;
}

export default function switchboard(pi: ExtensionAPI): void {
  const xdgState = process.env.XDG_STATE_HOME?.trim();
  const stateDir = process.env.SWITCHBOARD_STATE_DIR?.trim() || join(
    xdgState && xdgState.startsWith("/") ? xdgState : join(homedir(), ".local", "state"),
    "switchboard",
  );
  let ctx: ExtensionContext | undefined;
  let socket: Socket | undefined;
  let stopped = true;
  let timerStarted = false;
  let connectStarted = 0;
  let nextConnect = 0;
  let working = false;
  // omp is between attempts of a failed model call. Its transcript then ends
  // on the error, which it marks as retried only once the retries end.
  let retrying = false;
  let activeTools: string[] = [];
  let activeTool: string | undefined;
  let queued: string[] = [];
  let partial = "";
  let changed = false;
  let magicWords: MagicWord[] = [];
  let catalog = "";
  let nextCatalog = 0;
  // What the daemon was last told over the current connection.
  let toldHello = "";
  let toldPartial = "";
  let toldCatalog = "";
  let lastError = "the switchboard daemon is not running";
  // Ids of the latest messages taken from the page. The page sends a message
  // again under the same id when it could not learn whether it arrived.
  const taken: string[] = [];
  // Controls still being carried out, by the id the page gave them.
  const controlling = new Map<string, Promise<void>>();
  // Compactions started from the page that have not yet been seen to start.
  const compactionWatchers = new Set<() => void>();

  function safeWrite(target: Socket, payload: string): boolean {
    if (target.readyState !== "open") return false;
    try {
      target.write(payload);
      return true;
    } catch (error) {
      report(error);
      target.destroy();
      return false;
    }
  }

  function flush(): void {
    try {
      if (!ctx || socket?.readyState !== "open") return;
      if (socket.writableLength > 1_000_000) {
        socket.destroy();
        return;
      }
      const helloPayload: Record<string, unknown> = {
        type: "hello",
        session: ctx.sessionManager.getSessionId(),
        working,
      };
      if (retrying) helloPayload.retrying = true;
      if (activeTool) helloPayload.activeTool = activeTool;
      if (queued.length > 0) helloPayload.queued = queued;
      // Read on every flush: the terminal user switches models and modes
      // without an event this extension hears.
      const model = ctx.model;
      if (model) helloPayload.model = `${model.provider}/${model.id}`;
      const thinking = pi.getThinkingLevel();
      if (thinking) helloPayload.thinking = thinking;
      // omp gives each mode as `{status, ...}`; the daemon takes the status.
      const modes = ctx.sessionModes?.getState();
      const plan = modes?.plan?.status;
      const goal = modes?.goal?.status;
      if (typeof plan === "string" && typeof goal === "string") helloPayload.modes = { plan, goal };
      const hello = JSON.stringify(helloPayload);
      if (hello !== toldHello) {
        if (!safeWrite(socket, hello + "\n")) return;
        toldHello = hello;
      }
      if (partial !== toldPartial) {
        if (!safeWrite(socket, JSON.stringify({ type: "partial", text: partial }) + "\n")) return;
        toldPartial = partial;
      }
      if (changed) {
        if (!safeWrite(socket, '{"type":"changed"}\n')) return;
        changed = false;
      }
      // Last: reading the command list may throw, and the frames above must
      // still go out.
      if (Date.now() >= nextCatalog) {
        nextCatalog = Date.now() + CATALOG_EVERY;
        catalog = catalogFrame();
      }
      if (catalog && catalog !== toldCatalog) {
        if (!safeWrite(socket, catalog + "\n")) return;
        toldCatalog = catalog;
      }
    } catch (error) {
      report(error);
    }
  }

  /**
   * The commands omp lists besides its built-ins, and the magic words, as one
   * frame. The daemon hangs up on a longer line and this frame is resent on
   * every reconnection, so it stays within `CATALOG_BYTES`: commands that do
   * not fit are left out.
   */
  function catalogFrame(): string {
    const commands: { name: string; description?: string; source: string }[] = [];
    let bytes = Buffer.byteLength(JSON.stringify({ type: "catalog", commands, magicWords }));
    for (const command of pi.getCommands()) {
      if (commands.length === MAX_COMMANDS) break;
      const { name, description, source } = command;
      if (typeof name !== "string" || !name || name.length > MAX_COMMAND_NAME) continue;
      const entry: (typeof commands)[number] = {
        name: name.toWellFormed(),
        source: typeof source === "string" ? source.slice(0, MAX_COMMAND_NAME).toWellFormed() : "unknown",
      };
      if (typeof description === "string" && description.trim()) {
        entry.description = description.slice(0, MAX_DESCRIPTION).toWellFormed();
      }
      // One more byte for the comma before it.
      bytes += Buffer.byteLength(JSON.stringify(entry)) + 1;
      if (bytes > CATALOG_BYTES) break;
      commands.push(entry);
    }
    return JSON.stringify({ type: "catalog", commands, magicWords });
  }

  function report(error: unknown): void {
    // Never log a prompt. Network callbacks are outside omp's event-handler
    // isolation and must not throw into the host process.
    lastError = error instanceof Error ? error.message : String(error);
  }

  async function command(raw: unknown, source: Socket): Promise<void> {
    const message = record(raw);
    if (!message || message.type !== "command" || typeof message.requestId !== "string") return;
    const answer = (result: { ok: true } | { ok: false; error: string }): void => {
      safeWrite(source, JSON.stringify({ type: "result", requestId: message.requestId, ...result }) + "\n");
    };
    try {
      // The terminal may have switched to another session since the page asked.
      if (stopped || source !== socket || !ctx || message.session !== ctx.sessionManager.getSessionId()) {
        throw new Error("This terminal no longer shows that session");
      }
      if (message.action === "prompt") {
        if (typeof message.text !== "string" || !message.text.trim() || message.text.length > MAX_PROMPT) {
          throw new Error(`A message holds 1 to ${MAX_PROMPT} characters`);
        }
        if (typeof message.promptId !== "string" || !taken.includes(message.promptId)) {
          const mode = message.deliverAs === "steer" || message.deliverAs === "aside"
            ? message.deliverAs
            : "followUp";
          if (ctx.isIdle()) {
            pi.sendUserMessage(message.text, undefined);
          } else {
            pi.sendUserMessage(message.text, { deliverAs: mode as "steer" | "followUp" });
            if (mode === "followUp") {
              queued.push(listed(message.text));
              if (queued.length > 16) queued.shift();
              flush();
            }
          }
          if (typeof message.promptId === "string" && taken.push(message.promptId) > 64) taken.shift();
        }
      } else if (message.action === "abort") {
        await ctx.abort();
      } else if (message.action === "control") {
        const promptId = typeof message.promptId === "string" ? message.promptId : undefined;
        // A retried control must not act twice: a second `/compact` would
        // compact again and a second `/plan` would toggle back. A retry that
        // arrives while the first is still running shares its outcome.
        if (promptId === undefined || !taken.includes(promptId)) {
          const running = promptId === undefined ? undefined : controlling.get(promptId);
          if (running) {
            await running;
          } else {
            const applied = control(ctx, record(message.control));
            if (promptId !== undefined) controlling.set(promptId, applied);
            try {
              await applied;
            } finally {
              if (promptId !== undefined) controlling.delete(promptId);
            }
            if (promptId !== undefined && taken.push(promptId) > 64) taken.shift();
            flush();
          }
        }
      } else {
        throw new Error("Unknown command");
      }
      answer({ ok: true });
    } catch (error) {
      answer({ ok: false, error: error instanceof Error ? error.message : "The command failed" });
    }
  }

  // Never put prompt or pasted text in an error: errors reach the page and
  // `/switchboard`.
  async function control(context: ExtensionContext, control: Record<string, unknown> | undefined): Promise<void> {
    switch (control?.kind) {
      case "compact": {
        const focus = control.instructions === undefined || control.instructions === ""
          ? undefined
          : required(control.instructions, "A compaction focus").trim();
        // omp asks extensions `session_before_compact` only once its checks
        // pass (something to compact, none already running, a method that
        // can run): that question is the sign the compaction started, and a
        // failure after it shows in the terminal. The terminal's
        // `ctx.compact` reports a refusal there and resolves, so ending
        // before that question means omp refused. Until one of these comes,
        // the page has no answer, and after 10 s the daemon calls the
        // outcome unknown.
        const started = Promise.withResolvers<void>();
        compactionWatchers.add(started.resolve);
        try {
          const compaction = Promise.resolve(context.compact(focus));
          const first = await Promise.race([
            compaction.then(() => "ended" as const),
            started.promise.then(() => "started" as const),
          ]);
          if (first === "ended") {
            throw new Error(
              "omp did not start the compaction: there may be nothing to compact, or one is already running; the terminal says why",
            );
          }
          compaction.catch(report);
        } finally {
          compactionWatchers.delete(started.resolve);
        }
        return;
      }
      case "setModel": {
        const spec = required(control.model, "A model name").trim();
        const model = context.models.resolve(spec);
        if (!model) throw new Error(`No model matches ${spec}`);
        if (!await pi.setModel(model)) throw new Error(`No credentials for ${model.provider}/${model.id}`);
        return;
      }
      case "setThinking": {
        const level = control.level;
        if (typeof level !== "string" || !Object.hasOwn(THINKING_LEVELS, level)) {
          throw new Error("Unknown thinking level");
        }
        pi.setThinkingLevel(level as Parameters<typeof pi.setThinkingLevel>[0]);
        return;
      }
      case "mode": {
        const request = modeRequest(control);
        if (!context.sessionModes) throw new Error("Mode control needs the omp terminal UI");
        const result = await context.sessionModes.set(request);
        if (!result.ok) throw new Error(result.message);
        return;
      }
      case "paste": {
        const text = required(control.text, "Pasted text");
        if (context.ui.supportsEditor !== true) throw new Error("This terminal has no composer to paste into");
        context.ui.pasteToEditor(text);
        return;
      }
      default:
        throw new Error("Unknown control");
    }
  }

  function connect(): void {
    if (stopped || socket || Date.now() < nextConnect) return;
    nextConnect = Date.now() + 5000;
    try {
      // The daemon's socket is 0600 in its state directory: only this user's
      // processes reach it.
      const client = createConnection(join(stateDir, "extension.sock"));
      client.setEncoding("utf8");
      socket = client;
      connectStarted = Date.now();
      let incoming = "";
      client.on("connect", () => {
        try {
          if (stopped || socket !== client) { client.destroy(); return; }
          lastError = "";
          toldHello = "";
          toldPartial = "";
          toldCatalog = "";
          flush();
        } catch (error) { report(error); client.destroy(); }
      });
      client.on("data", (chunk: string) => {
        try {
          if (stopped || socket !== client) return;
          incoming += chunk;
          let start = 0;
          let end: number;
          while ((end = incoming.indexOf("\n", start)) !== -1) {
            if (end - start > MAX_LINE) {
              report(new Error("incoming frame exceeded maximum line length"));
              client.destroy();
              return;
            }
            const message = JSON.parse(incoming.slice(start, end));
            start = end + 1;
            if (record(message)?.type === "ping") {
              if (!safeWrite(client, '{"type":"pong"}\n')) return;
            } else {
              void command(message, client).catch(report);
            }
          }
          incoming = start > 0 ? incoming.slice(start) : incoming;
          if (incoming.length > MAX_LINE) {
            report(new Error("incoming frame exceeded maximum line length"));
            client.destroy();
            return;
          }
        } catch (error) { report(error); client.destroy(); }
      });
      client.on("error", error => {
        if (socket === client) report(error);
        client.destroy();
      });
      client.on("close", () => {
        if (socket !== client) return;
        socket = undefined;
        nextConnect = Date.now() + 5000;
        if (!lastError) lastError = "the switchboard daemon hung up; reconnecting";
      });
    } catch (error) { report(error); }
  }

  pi.on("session_start", (_event, context) => {
    // Subagents and print-mode runs are not sessions a person sits in.
    if (!context.hasUI || !process.stdin.isTTY || process.env.SWITCHBOARD_DISABLED === "1") return;
    stopped = false;
    ctx = context;
    working = !context.isIdle();
    if (!timerStarted) {
      timerStarted = true;
      context.setInterval(() => {
        try {
          if (stopped) return;
          if (socket?.connecting && Date.now() - connectStarted > 10_000) socket.destroy();
          connect();
          flush();
        } catch (error) {
          report(error);
        }
      }, 250);
    }
    nextCatalog = 0;
    // The magic-words extension may have announced its words before this
    // one loaded; asking again works in either load order.
    pi.events.emit("magic-words:request", undefined);
    connect();
  });
  pi.events.on("magic-words:catalog", data => {
    const words = magicWordsFrom(data);
    if (!words) return;
    magicWords = words;
    nextCatalog = 0;
    flush();
  });
  // Registered once: omp has no way to remove a handler. It lets every
  // compaction go ahead unchanged.
  pi.on("session_before_compact", () => {
    for (const started of compactionWatchers) started();
    compactionWatchers.clear();
  });
  const sessionChanged = (_event: unknown, context: ExtensionContext): void => {
    if (stopped) return;
    ctx = context;
    working = !context.isIdle();
    retrying = false;
    activeTools = [];
    activeTool = undefined;
    queued = [];
    partial = "";
    changed = true;
    nextCatalog = 0;
    flush();
  };
  pi.on("session_switch", sessionChanged);
  pi.on("session_branch", sessionChanged);
  pi.on("session_tree", sessionChanged);
  pi.on("session_compact", sessionChanged);
  pi.on("agent_start", (_event, context) => {
    if (stopped) return;
    ctx = context;
    working = true;
    flush();
  });
  pi.on("mode_changed", (_event, context) => {
    if (stopped) return;
    ctx = context;
    flush();
  });
  // The daemon reads the session again, so the error the transcript ends on
  // shows as work under way, then as the failure it became, if it did.
  pi.on("auto_retry_start", () => {
    if (stopped) return;
    retrying = true;
    changed = true;
    flush();
  });
  pi.on("auto_retry_end", () => {
    if (stopped) return;
    retrying = false;
    changed = true;
    flush();
  });
  pi.on("agent_end", (event, context) => {
    if (stopped) return;
    ctx = context;
    activeTools = [];
    activeTool = undefined;
    if (!event.willContinue && !context.hasPendingMessages()) {
      working = false;
      queued = [];
    }
    partial = "";
    changed = true;
    flush();
  });
  pi.on("tool_execution_start", event => {
    if (stopped) return;
    const name = record(event)?.toolName;
    if (typeof name === "string" && name) {
      activeTools.push(name);
      activeTool = name;
      flush();
    }
  });
  pi.on("tool_execution_end", event => {
    if (stopped) return;
    const name = record(event)?.toolName;
    if (typeof name === "string" && name) {
      const idx = activeTools.lastIndexOf(name);
      if (idx !== -1) activeTools.splice(idx, 1);
    } else {
      activeTools.pop();
    }
    activeTool = activeTools[activeTools.length - 1];
    flush();
  });
  pi.on("message_update", event => {
    if (stopped) return;
    const text = messageText(event.message, "assistant");
    // Sent on the next tick: a message updates far more often than that.
    if (text !== undefined) partial = tail(text);
  });
  pi.on("message_end", event => {
    if (stopped) return;
    if (messageText(event.message, "assistant") !== undefined) partial = "";
    // A follow-up leaves the list when the session takes it. A steer, and
    // what the user types in the terminal, are user messages too, and are
    // taken while follow-ups still wait.
    const said = messageText(event.message, "user");
    const at = said === undefined ? -1 : queued.indexOf(listed(said));
    if (at !== -1) queued.splice(at, 1);
    changed = true;
    flush();
  });
  pi.on("session_shutdown", () => {
    stopped = true;
    socket?.destroy();
    socket = undefined;
    ctx = undefined;
  });
  pi.registerCommand("switchboard", {
    description: "Show whether this session can be answered from the switchboard page",
    handler: async (_args, context) => {
      const connected = socket?.readyState === "open";
      context.ui.notify(
        stopped ? "This session is not shared with switchboard"
          : connected ? "Connected: the switchboard page can type into this session"
          : `Not connected to switchboard: ${lastError}`,
        connected ? "info" : "warning",
      );
    },
  });
  pi.registerCommand("link", {
    description: "Pin a GitHub PR, issue, Slack thread, or URL to this session in Switchboard",
    handler: async (args, context) => {
      const target = typeof args === "string" ? args.trim().toWellFormed() : "";
      if (!target) {
        context.ui.notify("Usage: /link <url-or-owner/repo#number>", "warning");
        return;
      }
      if (!isValidPinTarget(target)) {
        context.ui.notify(
          "Invalid target: expected an https:// URL, slack:// URL, or owner/repo#number (max 4096 bytes)",
          "warning",
        );
        return;
      }
      if (socket?.readyState !== "open") {
        context.ui.notify(`Not connected to switchboard: ${lastError}`, "warning");
        return;
      }
      if (!safeWrite(socket, JSON.stringify({ type: "pin", target }) + "\n")) {
        context.ui.notify(`Could not pin ${target}: ${lastError}`, "warning");
        return;
      }
      context.ui.notify(`Pinned ${target} in Switchboard`, "info");
    },
  });
}
