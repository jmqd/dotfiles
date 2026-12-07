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
const GITHUB_SHORTHAND = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#0*[1-9]\d*$/;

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
  let activeTools: string[] = [];
  let activeTool: string | undefined;
  let queued: string[] = [];
  let partial = "";
  let changed = false;
  // What the daemon was last told over the current connection.
  let toldHello = "";
  let toldPartial = "";
  let lastError = "the switchboard daemon is not running";
  // Ids of the latest messages taken from the page. The page sends a message
  // again under the same id when it could not learn whether it arrived.
  const taken: string[] = [];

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
      if (activeTool) helloPayload.activeTool = activeTool;
      if (queued.length > 0) helloPayload.queued = queued;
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
    } catch (error) {
      report(error);
    }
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
      } else {
        throw new Error("Unknown command");
      }
      answer({ ok: true });
    } catch (error) {
      answer({ ok: false, error: error instanceof Error ? error.message : "The command failed" });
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
    connect();
  });
  const sessionChanged = (_event: unknown, context: ExtensionContext): void => {
    if (stopped) return;
    ctx = context;
    working = !context.isIdle();
    activeTools = [];
    activeTool = undefined;
    queued = [];
    partial = "";
    changed = true;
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
