import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createConnection, createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import switchboard from "./index.ts";

// The daemon's limit on one frame (`LINE_BYTES` in src/links.rs).
const MAX_LINE_BYTES = 256 * 1024;

function strings(value: unknown): string[] {
  if (typeof value === "string") return [value];
  if (value === null || typeof value !== "object") return [];
  return Object.values(value).flatMap(strings);
}

/** A fake daemon and a fake omp host around one loaded extension. */
async function setup(t: { after(fn: () => unknown): void }, hasUI = true) {
  // Undo in reverse: the extension must hang up before the daemon can close.
  const cleanup: (() => unknown)[] = [];
  t.after(async () => { for (const step of cleanup.reverse()) await step(); });
  const stateDir = await mkdtemp(join(tmpdir(), "switchboard-"));
  cleanup.push(() => rm(stateDir, { recursive: true, force: true }));

  // Fake daemon: collect every frame, after checking the daemon would take it.
  const frames: Record<string, unknown>[] = [];
  let wake = (): void => {};
  let client: Socket | undefined;
  let clientClosed = Promise.withResolvers<void>();
  let connections = 0;
  const daemon = createServer(socket => {
    connections++;
    client = socket;
    clientClosed = Promise.withResolvers<void>();
    socket.on("close", () => clientClosed.resolve());
    socket.setEncoding("utf8");
    let buffered = "";
    socket.on("data", (chunk: string) => {
      buffered += chunk;
      let end: number;
      while ((end = buffered.indexOf("\n")) !== -1) {
        const line = buffered.slice(0, end);
        buffered = buffered.slice(end + 1);
        assert.ok(Buffer.byteLength(line) <= MAX_LINE_BYTES, "frame exceeds the daemon's line limit");
        const frame = JSON.parse(line);
        // serde_json refuses a string holding half a surrogate pair.
        for (const text of strings(frame)) assert.ok(text.isWellFormed(), "lone surrogate in a frame");
        frames.push(frame);
      }
      wake();
    });
  });
  const listening = Promise.withResolvers<void>();
  daemon.listen(join(stateDir, "extension.sock"), listening.resolve);
  await listening.promise;
  cleanup.push(() => {
    const closed = Promise.withResolvers<void>();
    daemon.close(() => closed.resolve());
    return closed.promise;
  });
  async function next(type: string): Promise<Record<string, unknown>> {
    for (;;) {
      const idx = frames.findIndex(frame => frame.type === type);
      if (idx !== -1) return frames.splice(idx, 1)[0]!;
      const arrived = Promise.withResolvers<void>();
      wake = arrived.resolve;
      await arrived.promise;
    }
  }

  // The extension only shares interactive terminal sessions.
  const tty = process.stdin.isTTY;
  process.stdin.isTTY = true;
  cleanup.push(() => { process.stdin.isTTY = tty; });
  const env = { ...process.env };
  process.env.SWITCHBOARD_STATE_DIR = stateDir;
  delete process.env.SWITCHBOARD_DISABLED;
  cleanup.push(() => { process.env = env; });

  // Fake omp host: only the events and methods the extension uses.
  const handlers = new Map<string, (event: unknown, context: unknown) => void>();
  const ticks: (() => void)[] = [];
  type Model = { provider: string; id: string };
  type Modes = { plan: string; goal: string; vibe: string };
  const host = {
    sessionId: "session-1",
    sessionIdError: null as Error | null,
    idle: true,
    sent: [] as { text: string; options: unknown }[],
    aborts: 0,
    notices: [] as { message: string; level: string }[],
    model: undefined as Model | undefined,
    models: [] as Model[],
    thinking: undefined as string | undefined,
    // Undefined as outside the omp terminal UI.
    modes: undefined as Modes | undefined,
    modeRequests: [] as Record<string, unknown>[],
    modeRefusal: undefined as string | undefined,
    compactions: [] as (string | undefined)[],
    // How the next compaction goes: rejected with a message, seen to start,
    // or over without starting, as the terminal's compact is when omp refuses.
    compactOutcome: "start" as "start" | "unstarted" | { refusal: string },
    supportsEditor: undefined as boolean | undefined,
    pasted: [] as string[],
    commands: [] as Record<string, unknown>[],
  };
  const context = {
    hasUI,
    sessionManager: {
      getSessionId: () => {
        if (host.sessionIdError) throw host.sessionIdError;
        return host.sessionId;
      },
    },
    isIdle: () => host.idle,
    hasPendingMessages: () => false,
    setInterval: (tick: () => void) => { ticks.push(tick); },
    abort: async () => { host.aborts++; },
    get model() { return host.model; },
    models: {
      resolve: (spec: string) => host.models.find(m => `${m.provider}/${m.id}` === spec || m.id === spec),
    },
    compact: async (instructions?: string): Promise<void> => {
      const outcome = host.compactOutcome;
      if (typeof outcome === "object") throw new Error(outcome.refusal);
      host.compactions.push(instructions);
      if (outcome === "unstarted") return;
      // omp prepares first, then asks extensions before it summarizes.
      await Promise.resolve();
      handlers.get("session_before_compact")?.({ customInstructions: instructions }, context);
      // The compaction outlasts the moment the page is answered.
      await Promise.withResolvers<void>().promise;
    },
    get sessionModes() {
      if (!host.modes) return undefined;
      const modes = host.modes;
      return {
        // The shape omp 19.1.0 gives: a status object per mode.
        getState: () => ({
          plan: { status: modes.plan, planFilePath: "plan.md" },
          vibe: { status: modes.vibe },
          goal: { status: modes.goal, objective: "ship it" },
          loop: { status: "inactive" },
        }),
        set: async (request: Record<string, unknown>) => {
          host.modeRequests.push(request);
          return host.modeRefusal
            ? { ok: false, code: "conflict", message: host.modeRefusal, state: modes }
            : { ok: true, changed: true };
        },
      };
    },
    ui: {
      notify: (message: string, level: string) => {
        host.notices.push({ message, level });
      },
      get supportsEditor() { return host.supportsEditor; },
      pasteToEditor: (text: string) => { host.pasted.push(text); },
    },
  };
  // omp's event bus, shared with the other extensions of the session.
  const bus = new Map<string, ((data: unknown) => void)[]>();
  const busEmit = (channel: string, data: unknown): void => {
    for (const handler of bus.get(channel) ?? []) handler(data);
  };
  const commands = new Map<string, (args: string, context: unknown) => Promise<void>>();
  const pi = {
    on: (event: string, handler: (event: unknown, context: unknown) => void) => { handlers.set(event, handler); },
    sendUserMessage: (text: string, options: unknown) => { host.sent.push({ text, options }); },
    registerCommand: (name: string, spec: { handler: (args: string, context: unknown) => Promise<void> }) => {
      commands.set(name, spec.handler);
    },
    getCommands: () => host.commands,
    getThinkingLevel: () => host.thinking,
    setThinkingLevel: (level: string) => { host.thinking = level; },
    setModel: async (model: Model) => {
      if (model.provider === "nokey") return false;
      host.model = model;
      return true;
    },
    events: {
      on: (channel: string, handler: (data: unknown) => void) => {
        bus.set(channel, [...(bus.get(channel) ?? []), handler]);
      },
      emit: busEmit,
    },
  };
  const emit = (event: string, payload: unknown = {}): void => handlers.get(event)?.(payload, context);
  const slash = (name: string, args: string): Promise<void> => commands.get(name)!(args, context);
  switchboard(pi as unknown as Parameters<typeof switchboard>[0]);
  cleanup.push(() => emit("session_shutdown"));

  /** Sends a command as the daemon does and returns the extension's answer. */
  async function command(fields: Record<string, unknown>): Promise<Record<string, unknown>> {
    client!.write(JSON.stringify({ type: "command", requestId: "r1", ...fields }) + "\n");
    return next("result");
  }
  return {
    emit,
    slash,
    next,
    command,
    sendRaw: (raw: string) => client!.write(raw),
    busEmit,
    onBus: pi.events.on,
    waitClosed: () => clientClosed.promise,
    frames,
    host,
    stateDir,
    tick: () => { for (const tick of ticks) tick(); },
    connections: () => connections,
  };
}

test("a session says who it is, when it works, and what it is writing", { timeout: 10_000 }, async t => {
  const { emit, next, tick } = await setup(t);
  emit("session_start");
  assert.deepEqual(await next("hello"), { type: "hello", session: "session-1", working: false });

  emit("agent_start");
  assert.deepEqual(await next("hello"), { type: "hello", session: "session-1", working: true });

  // Unfinished text goes out on the tick, cut to its end without splitting
  // an emoji: one of these ends puts the cut inside a pair.
  for (const end of [" end", " end."]) {
    const text = `start ${"😀".repeat(7000)}${end}`;
    emit("message_update", { message: { role: "assistant", content: [{ type: "thinking", thinking: "hm" }, { type: "text", text }] } });
    tick();
    const partial = (await next("partial")).text as string;
    assert.ok(partial.endsWith(`😀${end}`) && partial.startsWith("😀"), "not the end of the text");
    assert.ok(partial.length <= 8000);
  }

  // A finished message is in the transcript: the daemon is told to read it,
  // and the unfinished text is withdrawn.
  emit("message_end", { message: { role: "assistant", content: [{ type: "text", text: "done" }] } });
  assert.equal((await next("partial")).text, "");
  await next("changed");

  emit("agent_end", { willContinue: false });
  assert.deepEqual(await next("hello"), { type: "hello", session: "session-1", working: false });
});

test("a command from the page acts on the session the terminal shows", { timeout: 10_000 }, async t => {
  const { emit, next, command, host } = await setup(t);
  emit("session_start");
  await next("hello");

  assert.deepEqual(await command({ session: "session-1", action: "prompt", text: "run the tests" }), { type: "result", requestId: "r1", ok: true });
  // During a turn the message waits for the turn to end and reports its queue.
  host.idle = false;
  await command({ session: "session-1", action: "prompt", text: "then commit" });
  assert.deepEqual(await next("hello"), {
    type: "hello",
    session: "session-1",
    working: false,
    queued: ["then commit"],
  });
  // Steering mid-turn delivers immediately with deliverAs: "steer".
  await command({ session: "session-1", action: "prompt", text: "stop and fix lint", deliverAs: "steer" });
  assert.deepEqual(host.sent, [
    { text: "run the tests", options: undefined },
    { text: "then commit", options: { deliverAs: "followUp" } },
    { text: "stop and fix lint", options: { deliverAs: "steer" } },
  ]);

  // The page sends a message again under the same id when it could not
  // learn whether the first one arrived: the session must not hear it twice.
  host.idle = true;
  for (let attempt = 0; attempt < 2; attempt++) {
    assert.equal((await command({ session: "session-1", action: "prompt", text: "ship it", promptId: "p1" })).ok, true);
  }
  assert.deepEqual(host.sent.slice(3), [{ text: "ship it", options: undefined }]);
  host.sent.length = 3;

  assert.equal((await command({ session: "session-1", action: "abort" })).ok, true);
  assert.equal(host.aborts, 1);

  // Refused, with nothing sent: an empty message, an unknown action, and a
  // command for a session this terminal has since left.
  assert.equal((await command({ session: "session-1", action: "prompt", text: " " })).ok, false);
  assert.equal((await command({ session: "session-1", action: "erase" })).ok, false);
  host.sessionId = "session-2";
  assert.equal((await command({ session: "session-1", action: "prompt", text: "hello" })).ok, false);
  assert.equal(host.sent.length, 3);
  assert.equal(host.aborts, 1);

  // The switch itself tells the daemon which session the terminal now shows.
  emit("session_switch");
  assert.equal((await next("hello")).session, "session-2");
});

test("a follow-up stays listed until the session takes that message", { timeout: 10_000 }, async t => {
  const { emit, next, command, host } = await setup(t);
  emit("session_start");
  await next("hello");
  const taken = (text: string): void => emit("message_end", { message: { role: "user", content: [{ type: "text", text }] } });

  host.idle = false;
  await command({ session: "session-1", action: "prompt", text: "then commit" });
  assert.deepEqual((await next("hello")).queued, ["then commit"]);
  // A steer is taken before the follow-up that waits, and is a user message
  // like it.
  await command({ session: "session-1", action: "prompt", text: "stop and fix lint", deliverAs: "steer" });
  taken("stop and fix lint");
  await command({ session: "session-1", action: "prompt", text: "and push" });
  assert.deepEqual((await next("hello")).queued, ["then commit", "and push"]);

  taken("then commit");
  assert.deepEqual((await next("hello")).queued, ["and push"]);
});

test("the daemon hears when omp retries a failed call, and reads the session again", { timeout: 10_000 }, async t => {
  const { emit, next } = await setup(t);
  emit("session_start");
  await next("hello");
  emit("agent_start");
  await next("hello");

  emit("auto_retry_start", { attempt: 1, maxAttempts: 3, delayMs: 2000, errorMessage: "429" });
  assert.deepEqual(await next("hello"), { type: "hello", session: "session-1", working: true, retrying: true });
  await next("changed");

  emit("auto_retry_end", { success: false, attempt: 3, finalError: "429" });
  assert.deepEqual(await next("hello"), { type: "hello", session: "session-1", working: true });
  await next("changed");
});

test("tool execution and /link frames reach the daemon", { timeout: 10_000 }, async t => {
  const { emit, slash, next } = await setup(t);
  emit("session_start");
  await next("hello");

  emit("agent_start");
  await next("hello");
  emit("tool_execution_start", { toolName: "bash" });
  assert.deepEqual(await next("hello"), {
    type: "hello",
    session: "session-1",
    working: true,
    activeTool: "bash",
  });
  emit("tool_execution_end", { toolName: "bash" });
  assert.deepEqual(await next("hello"), {
    type: "hello",
    session: "session-1",
    working: true,
  });

  await slash("link", "https://github.com/acme/widgets/pull/77");
  assert.deepEqual(await next("pin"), {
    type: "pin",
    target: "https://github.com/acme/widgets/pull/77",
  });
});

test("a run without a terminal user interface is not shared", { timeout: 10_000 }, async t => {
  const { emit, tick, next, stateDir, connections } = await setup(t, false);
  emit("session_start");
  tick();
  // The daemon accepts in order, so once a later connection has been heard
  // from, one made by the extension would have been counted.
  const probe = createConnection(join(stateDir, "extension.sock"));
  probe.write('{"type":"probe"}\n');
  await next("probe");
  probe.destroy();
  assert.equal(connections(), 1);
});

test("pipelined large commands and expanded or emoji prompts succeed without dropping the socket", { timeout: 10_000 }, async t => {
  const { emit, next, command, sendRaw, host } = await setup(t);
  emit("session_start");
  await next("hello");

  // Two 140 KB commands written together exceed 256 KB combined, but each frame fits MAX_LINE.
  const firstText = "a".repeat(140_000);
  const secondText = "b".repeat(140_000);
  sendRaw(
    JSON.stringify({ type: "command", requestId: "pipe-1", session: "session-1", action: "prompt", text: firstText }) +
      "\n" +
      JSON.stringify({ type: "command", requestId: "pipe-2", session: "session-1", action: "prompt", text: secondText }) +
      "\n",
  );
  const res1 = await next("result");
  const res2 = await next("result");
  assert.deepEqual(
    [res1, res2].sort((a, b) => String(a.requestId).localeCompare(String(b.requestId))),
    [
      { type: "result", requestId: "pipe-1", ok: true },
      { type: "result", requestId: "pipe-2", ok: true },
    ],
  );
  assert.equal(host.sent.length, 2);
  assert.equal(host.sent[0]!.text, firstText);
  assert.equal(host.sent[1]!.text, secondText);

  // 20,000 astral-plane emoji (40,000 UTF-16 units) and expanded prompts pass; oversized prompts are refused.
  const emojis = "😀".repeat(20_000);
  assert.equal((await command({ session: "session-1", action: "prompt", text: emojis })).ok, true);
  assert.equal(host.sent[2]!.text, emojis);

  const tooLong = "x".repeat(200_000);
  assert.equal((await command({ session: "session-1", action: "prompt", text: tooLong })).ok, false);
  assert.equal(host.sent.length, 3);
});

test("an oversized single frame closes the socket and flush errors stay isolated from the host", { timeout: 10_000 }, async t => {
  const { emit, next, tick, sendRaw, waitClosed, host } = await setup(t);
  emit("session_start");
  await next("hello");

  // Throwing from getSessionId inside the interval tick must not throw into omp.
  host.sessionIdError = new Error("session manager unavailable");
  assert.doesNotThrow(() => tick());
  host.sessionIdError = null;

  // A single frame past the 256,000-char line limit closes the connection cleanly.
  sendRaw("x".repeat(260_000));
  await waitClosed();
});

test("/link validates targets before notifying and sending a pin frame", { timeout: 10_000 }, async t => {
  const { emit, slash, next, frames, host } = await setup(t);
  emit("session_start");
  await next("hello");

  const invalid = [
    "",
    "not-a-url",
    "http://github.com/acme/widgets/pull/1",
    "javascript:alert(1)",
    "file:///etc/passwd",
    "https://-bad-host/x",
    "https://github.com/acme/widgets pull/1",
    "acme/widgets#0",
    `https://example.com/${"a".repeat(4100)}`,
  ];
  for (const target of invalid) {
    host.notices.length = 0;
    await slash("link", target);
    assert.equal(host.notices.at(-1)?.level, "warning", `expected warning for ${target}`);
  }
  assert.equal(frames.filter(f => f.type === "pin").length, 0);

  for (const valid of [
    "acme/widgets#42",
    "slack://channel?team=T1&id=C1",
    "https://github.com/acme/widgets/pull/99",
  ]) {
    host.notices.length = 0;
    await slash("link", valid);
    assert.equal(host.notices.at(-1)?.level, "info", `expected info for ${valid}`);
    assert.deepEqual(await next("pin"), { type: "pin", target: valid });
  }
});

test("the page learns the terminal's model, thinking level and modes", { timeout: 10_000 }, async t => {
  const { emit, next, tick, host } = await setup(t);
  host.model = { provider: "anthropic", id: "claude-opus-5" };
  host.thinking = "high";
  host.modes = { plan: "active", goal: "inactive", vibe: "inactive" };
  emit("session_start");
  assert.deepEqual(await next("hello"), {
    type: "hello",
    session: "session-1",
    working: false,
    model: "anthropic/claude-opus-5",
    thinking: "high",
    modes: { plan: "active", goal: "inactive" },
  });

  // A switch made in the terminal reaches the page on the next tick.
  host.model = { provider: "openai", id: "gpt-6" };
  host.modes = { plan: "inactive", goal: "active", vibe: "inactive" };
  tick();
  const hello = await next("hello");
  assert.equal(hello.model, "openai/gpt-6");
  assert.deepEqual(hello.modes, { plan: "inactive", goal: "active" });
});

test("the page learns the session's commands and magic words", { timeout: 10_000 }, async t => {
  const { emit, next, host, busEmit, onBus } = await setup(t);
  host.commands = [
    { name: "review", description: "Review the diff", source: "extension" },
    { name: "tidy", source: "prompt", location: "user", path: "/prompts/tidy.md" },
    { name: "explain", description: "d".repeat(400), source: "skill", path: "/skills/explain/SKILL.md" },
    { name: 42, source: "extension" },
  ];
  // The magic-words extension answers the request Switchboard makes when
  // the session starts, whichever of the two loaded first.
  onBus("magic-words:request", () => busEmit("magic-words:catalog", [
    { word: "ultrathink", hue: [0, 330] },
    { word: "chillax", hue: [180, 235], lightness: [62, 45] },
    { word: "Shout", hue: [0, 10] },
    { word: "nohue", hue: [0] },
  ]));
  emit("session_start");
  await next("hello");
  assert.deepEqual(await next("catalog"), {
    type: "catalog",
    commands: [
      { name: "review", description: "Review the diff", source: "extension" },
      { name: "tidy", source: "prompt" },
      { name: "explain", description: "d".repeat(300), source: "skill" },
    ],
    magicWords: [
      { word: "ultrathink", hue: [0, 330] },
      { word: "chillax", hue: [180, 235], lightness: [62, 45] },
    ],
  });

  // A new list of words goes out at once; something that is not a list is ignored.
  busEmit("magic-words:catalog", "workflowz");
  busEmit("magic-words:catalog", [{ word: "workflowz", hue: [30, 150] }]);
  assert.deepEqual((await next("catalog")).magicWords, [{ word: "workflowz", hue: [30, 150] }]);
});

test("a model named on the page is resolved and switched to in the terminal", { timeout: 10_000 }, async t => {
  const { emit, next, command, host } = await setup(t);
  host.models = [{ provider: "anthropic", id: "claude-opus-5" }, { provider: "nokey", id: "m1" }];
  emit("session_start");
  await next("hello");
  const control = (fields: Record<string, unknown>) =>
    command({ session: "session-1", action: "control", control: fields });

  assert.deepEqual(await control({ kind: "setModel", model: "claude-opus-5" }), { type: "result", requestId: "r1", ok: true });
  assert.equal((await next("hello")).model, "anthropic/claude-opus-5");
  assert.deepEqual(await control({ kind: "setModel", model: "gpt-9" }), {
    type: "result",
    requestId: "r1",
    ok: false,
    error: "No model matches gpt-9",
  });
  assert.equal((await control({ kind: "setModel", model: "nokey/m1" })).error, "No credentials for nokey/m1");
  assert.deepEqual(host.model, { provider: "anthropic", id: "claude-opus-5" });

  assert.equal((await control({ kind: "setThinking", level: "xhigh" })).ok, true);
  assert.equal((await next("hello")).thinking, "xhigh");
  assert.equal((await control({ kind: "setThinking", level: "loud" })).error, "Unknown thinking level");

  // A control, like a message, is for the session the terminal shows.
  const elsewhere = await command({ session: "session-9", action: "control", control: { kind: "setThinking", level: "low" } });
  assert.equal(elsewhere.error, "This terminal no longer shows that session");
  assert.equal(host.thinking, "xhigh");
});

test("text from the page is pasted only into a terminal composer", { timeout: 10_000 }, async t => {
  const { emit, next, command, host } = await setup(t);
  emit("session_start");
  await next("hello");
  const paste = { session: "session-1", action: "control", control: { kind: "paste", text: "/review the diff" } };

  assert.equal((await command(paste)).error, "This terminal has no composer to paste into");
  assert.deepEqual(host.pasted, []);
  host.supportsEditor = true;
  assert.equal((await command(paste)).ok, true);
  assert.deepEqual(host.pasted, ["/review the diff"]);
});

test("plan, goal and compaction controls reach omp, and its refusals reach the page", { timeout: 10_000 }, async t => {
  const { emit, next, command, host } = await setup(t);
  emit("session_start");
  await next("hello");
  const control = (fields: Record<string, unknown>) =>
    command({ session: "session-1", action: "control", control: fields });

  assert.equal((await control({ kind: "mode", mode: "plan", op: "enter" })).error, "Mode control needs the omp terminal UI");
  host.modes = { plan: "inactive", goal: "inactive", vibe: "inactive" };
  assert.equal((await control({ kind: "mode", mode: "plan", op: "enter" })).ok, true);
  assert.equal((await control({ kind: "mode", mode: "goal", op: "enter", objective: " ship v2 " })).ok, true);
  assert.equal((await control({ kind: "mode", mode: "goal", op: "enter" })).ok, false);
  assert.equal((await control({ kind: "mode", mode: "loop", op: "enter" })).error, "Unknown mode change");
  host.modeRefusal = "Leave plan mode first";
  assert.equal((await control({ kind: "mode", mode: "goal", op: "pause" })).error, "Leave plan mode first");
  assert.deepEqual(host.modeRequests, [
    { mode: "plan", action: "enter" },
    { mode: "goal", action: "enter", objective: "ship v2" },
    { mode: "goal", action: "pause" },
  ]);

  // The page hears that a compaction started once omp asks extensions about
  // it, without waiting for its end.
  assert.equal((await control({ kind: "compact", instructions: "keep the API notes" })).ok, true);
  assert.deepEqual(host.compactions, ["keep the API notes"]);
  // The terminal's compact reports a refusal on screen and resolves: ending
  // before omp asks extensions means it never started.
  host.compactOutcome = "unstarted";
  assert.equal(
    (await control({ kind: "compact" })).error,
    "omp did not start the compaction: there may be nothing to compact, or one is already running; the terminal says why",
  );
  host.compactOutcome = { refusal: "Compaction already in progress" };
  assert.equal((await control({ kind: "compact" })).error, "Compaction already in progress");

  assert.equal((await control({ kind: "undo" })).error, "Unknown control");
});

test("a control the page sends again under the same id acts once", { timeout: 10_000 }, async t => {
  const { emit, next, command, sendRaw, host } = await setup(t);
  host.modes = { plan: "inactive", goal: "inactive", vibe: "inactive" };
  emit("session_start");
  await next("hello");
  const plan = { session: "session-1", action: "control", control: { kind: "mode", mode: "plan", op: "enter" } };

  // A second /plan would toggle plan mode back off.
  for (let attempt = 0; attempt < 2; attempt++) {
    assert.equal((await command({ ...plan, promptId: "c1" })).ok, true);
  }
  assert.equal(host.modeRequests.length, 1);

  // A refused control is not taken: trying it again acts again.
  host.modeRefusal = "A turn is running";
  assert.equal((await command({ ...plan, promptId: "c2" })).error, "A turn is running");
  host.modeRefusal = undefined;
  assert.equal((await command({ ...plan, promptId: "c2" })).ok, true);
  assert.equal(host.modeRequests.length, 3);

  // A retry that arrives while the first is still starting shares its outcome.
  const compact = { type: "command", session: "session-1", action: "control", control: { kind: "compact" }, promptId: "c3" };
  sendRaw(`${JSON.stringify({ ...compact, requestId: "x1" })}\n${JSON.stringify({ ...compact, requestId: "x2" })}\n`);
  const answers = [await next("result"), await next("result")];
  assert.deepEqual(answers.map(a => [a.requestId, a.ok]).sort(), [["x1", true], ["x2", true]]);
  assert.equal(host.compactions.length, 1);
});

test("a catalog stays within the daemon's line limit, keeping the first commands that fit", { timeout: 10_000 }, async t => {
  const { emit, next, host, busEmit } = await setup(t);
  // 300 three-byte characters per description: 512 of them would take ~470 KB.
  host.commands = Array.from({ length: 512 }, (_, i) => ({
    name: `command-${i}`,
    description: "€".repeat(400),
    source: "extension",
  }));
  busEmit("magic-words:catalog", [{ word: "ultrathink", hue: [0, 330] }]);
  emit("session_start");
  await next("hello");
  const catalog = await next("catalog");
  assert.ok(Buffer.byteLength(JSON.stringify(catalog)) <= 192 * 1024, "catalog over its byte budget");
  assert.deepEqual(catalog.magicWords, [{ word: "ultrathink", hue: [0, 330] }]);
  const names = (catalog.commands as { name: string }[]).map(c => c.name);
  assert.ok(names.length > 100 && names.length < 512, `kept ${names.length} commands`);
  assert.deepEqual(names, host.commands.slice(0, names.length).map(c => c.name));
});
