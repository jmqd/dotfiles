// Works out what the page shows of the review queue and of a leverage
// reading: models read a session's commits and pick the few decisions a
// human should judge, with a map of the code to read them against. Nothing
// here touches the page, so tests/leverage.test.ts runs this file under
// Node as the browser loads it, after web/review.js, whose functions it
// uses.
//
// A queue entry is `{session, subject, branch, mixed, commits, changed,
// blocks, reading}`. `blocks` is `{state: "counted", pending, seconds}` or
// `{state: "unknown", why}`, and `reading` is the reading at a glance: its
// `state`, and for a `ready` one how many `flags` it has and how many are
// `open`.
//
// A reading is what `GET /api/sessions/{id}/leverage` sends. Its `state` is
// `off`, `unavailable`, `notCommits`, `noChanges`, `unread`, `waiting`,
// `reading` (with `since`, in seconds) or `read` (with `record`). A record
// is `{subject, session, startedAt, finishedAt, readers, outcome, answers,
// settled, again}`: each reader `{model, seconds, state, reply | why}`, the
// outcome `ready` (with `report`), `empty`, `tooLarge` or `failed`,
// `answers` what was said of each flag, by its place in the report,
// `settled` what was said of the flags of earlier readings of the same
// work, each `{title, decided, verdict, note}`, and `again` null or, when
// reading the change again came to no report, `{at, why}`.

/** A model as it is said aloud: without who serves it and how hard it thinks. */
function leverageModelName(model) {
  const served = model.slice(model.lastIndexOf("/") + 1);
  const effort = served.indexOf(":");
  return effort < 0 ? served : served.slice(0, effort);
}

/**
 * Distinct display names for a list of model specs: uses the short base name
 * when unique, falling back to `name:effort` or the full spec on collisions.
 */
function leverageModelNames(models) {
  const bases = models.map(leverageModelName);
  const counts = new Map();
  for (const base of bases) counts.set(base, (counts.get(base) ?? 0) + 1);
  const withEffort = models.map((model, i) =>
    counts.get(bases[i]) === 1 ? bases[i] : model.slice(model.lastIndexOf("/") + 1),
  );
  const effortCounts = new Map();
  for (const name of withEffort) effortCounts.set(name, (effortCounts.get(name) ?? 0) + 1);
  return models.map((model, i) => (effortCounts.get(withEffort[i]) === 1 ? withEffort[i] : model));
}

/** Names as a sentence lists them. */
function leverageList(names) {
  if (names.length <= 2) return names.join(" and ");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

function leverageCount(count, noun) {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/** What of a queue entry's work waits, in one phrase. */
function queueWorkText(entry) {
  const { blocks } = entry;
  if (blocks.state === "counted") {
    return blocks.pending > 0
      ? `${leverageCount(blocks.pending, "block")} · about ${reviewDuration(blocks.seconds)}`
      : "every block approved";
  }
  const size = [
    entry.commits !== null && leverageCount(entry.commits, "commit"),
    entry.changed && leverageCount(entry.changed.files, "file"),
  ].filter(Boolean);
  return [...size, "blocks not counted"].join(" · ");
}

/**
 * The reading of a queue entry as a badge `{text, tone}`, or null when
 * there is nothing to say of it: no model reads, or none has yet.
 */
function queueReadingBadge(reading) {
  switch (reading.state) {
    case "off":
    case "unread":
    case "empty":
      return null;
    case "waiting":
      return { text: "to be read", tone: "" };
    case "reading":
      return { text: "being read", tone: "warn" };
    case "ready":
      if (reading.open > 0) return { text: leverageCount(reading.open, "decision"), tone: "bad" };
      return { text: reading.flags > 0 ? "decisions answered" : "nothing flagged", tone: "ok" };
    case "tooLarge":
      return { text: "too large to read", tone: "" };
    case "failed":
      return { text: "reading failed", tone: "bad" };
    default:
      throw new Error(`unknown reading state ${reading.state}`);
  }
}

/**
 * The session to read after `sessionId`, in the queue's order and round to
 * its start: the next one in it, or its first when `sessionId` is not in
 * it. Null when no other session waits.
 */
function queueNext(queue, sessionId) {
  const at = queue.findIndex((entry) => entry.session === sessionId);
  const others = [...queue.slice(at + 1), ...queue.slice(0, Math.max(0, at))];
  return others.find((entry) => entry.session !== sessionId)?.session ?? null;
}

/** What decides when a reading is asked for again: the review it is of, and any reading that moved. */
function leverageStamp(session, plan, seq) {
  return `${reviewStamp(session, plan)} ${JSON.stringify(plan ?? null)} ${seq ?? ""}`;
}

/** The report of a reading that came to one, else null. */
function leverageReport(reading) {
  const outcome = reading?.state === "read" ? reading.record.outcome : null;
  return outcome?.state === "ready" ? outcome.report : null;
}

/**
 * Who read, as `{read, failed}`: the names of the readers that answered,
 * and each one that did not with why.
 */
function leverageReaders(record) {
  const names = leverageModelNames(record.readers.map((reader) => reader.model));
  const read = [];
  const failed = [];
  record.readers.forEach((reader, idx) => {
    if (reader.state === "answered") read.push(names[idx]);
    else if (reader.state === "failed") failed.push({ name: names[idx], why: reader.why });
  });
  return { read, failed };
}

/**
 * A reading in one line, as `{text, ask}`. `ask` is what the reader can
 * ask for next: `"read"` a change that has no reading, `"again"` one whose
 * reading can be made again, or null when there is nothing to ask.
 * `now` is the time in seconds. Null when the review has nothing a model
 * could read and that needs no saying.
 */
function leverageStatus(reading, now) {
  const kb = (bytes, roundUp = false) => `${roundUp ? Math.ceil(bytes / 1000) : Math.round(bytes / 1000)} KB`;
  const models = () => leverageList(leverageModelNames(reading.models));
  switch (reading.state) {
    case "unavailable":
    case "noChanges":
      return null;
    case "off":
      return { text: "No model reads here: the daemon was started without --review-model.", ask: null };
    case "notCommits":
      return { text: "Models read commits, and this review is of something else.", ask: null };
    case "unread":
      return {
        text: `Not read yet. ${models()} can pick the decisions in these commits that need you.`,
        ask: "read",
      };
    case "waiting":
      return { text: "To be read once the readers are done with another change.", ask: null };
    case "reading": {
      const minutes = Math.max(0, Math.round((now - reading.since) / 60));
      const since = minutes < 1 ? "just now" : `${minutes} min ago`;
      return { text: `${models()} started reading ${since}. A reading takes a few minutes.`, ask: null };
    }
    case "read": {
      const { outcome } = reading.record;
      const { read, failed } = leverageReaders(reading.record);
      // A reader's own words may end in a full stop; the sentences here do.
      const sentences = (parts) => parts.map((part) => `${part.replace(/[.\s]+$/, "")}.`).join(" ");
      const lost = failed.map((reader) => `${reader.name} failed: ${reader.why}`);
      switch (outcome.state) {
        case "ready": {
          // The report stands when reading the change again came to nothing.
          const again = reading.record.again;
          const fruitless = again ? [`Reading them again came to nothing: ${again.why}`] : [];
          return {
            text: sentences([`Read by ${leverageList(read)}`, ...lost, ...fruitless]),
            ask: "again",
          };
        }
        case "empty":
          return { text: "These commits change nothing a model could read.", ask: "again" };
        case "tooLarge": {
          const roundedSame =
            outcome.bytes > outcome.limit && Math.round(outcome.bytes / 1000) <= Math.round(outcome.limit / 1000);
          return {
            text: `These commits change ${kb(outcome.bytes, roundedSame)}, more than a reader is given whole (${kb(outcome.limit)}). Narrow the review, then have it read.`,
            ask: "again",
          };
        }
        case "failed":
          return { text: sentences([`The reading failed: ${outcome.why}`, ...lost]), ask: "again" };
        default:
          throw new Error(`unknown reading outcome ${outcome.state}`);
      }
    }
    default:
      throw new Error(`unknown reading state ${reading.state}`);
  }
}

/**
 * The flags of a reading as cards `{key, index, flag, answer, raisedBy}`,
 * most leverage first: `answer` is what was said of the flag, or null, and
 * `raisedBy` names the readers that raised it.
 */
function leverageFlagCards(reading) {
  const report = leverageReport(reading);
  if (!report) return [];
  const { readers, answers } = reading.record;
  const names = leverageModelNames(readers.map((reader) => reader.model));
  return report.flags.map((flag, index) => ({
    key: `flag:${index}`,
    index,
    flag,
    answer: answers[index] ?? null,
    raisedBy: flag.raisedBy.filter((at) => at >= 0 && at < names.length).map((at) => names[at]),
  }));
}

/** Whether a card of a review, a flag or a block, has nothing said of it. */
function leverageOpen(card) {
  return card.flag ? !card.answer : !card.block.said;
}

/** The card to start reading at: the first nothing was said of, flags before blocks, else the first. */
function leverageStart(cards) {
  return (cards.find(leverageOpen) ?? cards[0])?.key ?? null;
}

/**
 * Where to read on once something is said of `key`: the next card nothing
 * was said of, looking on from the start after the last. When every other
 * card has been answered it is the card after `key`, and null when `key`
 * is the only card.
 */
function leverageAfter(cards, key) {
  const at = cards.findIndex((card) => card.key === key);
  const others = [...cards.slice(at + 1), ...cards.slice(0, Math.max(0, at))];
  return (others.find(leverageOpen) ?? others[0])?.key ?? null;
}

/** `reading` once `verdict` is kept of the flag at `index`, at `at` in seconds. */
function leverageAnswered(reading, index, verdict, note, at) {
  const answers = { ...reading.record.answers, [index]: { verdict, note, at } };
  return { ...reading, record: { ...reading.record, answers } };
}

/** What an answer to a flag says, in a word or two. */
function leverageAnswerText(answer) {
  switch (answer.verdict) {
    case "approved":
      return "Stands";
    case "rejected":
      return "To change";
    case "comment":
      return "Comment";
    default:
      throw new Error(`unknown verdict ${answer.verdict}`);
  }
}

/**
 * The calls of a report as lines `{from, to}`, each caller once with all it
 * calls, entry points first: topologically ordered (Kahn's algorithm, ignoring
 * self-loops) so every caller precedes its callees wherever the graph is
 * acyclic, falling back to declaration order inside cycles.
 */
function leverageCallLines(calls) {
  const callees = new Map();
  for (const { from, to } of calls) {
    if (!callees.has(from)) callees.set(from, []);
    if (!callees.get(from).includes(to)) callees.get(from).push(to);
  }
  const indegree = new Map();
  for (const from of callees.keys()) indegree.set(from, 0);
  for (const [from, list] of callees.entries()) {
    for (const to of list) {
      if (to !== from && indegree.has(to)) indegree.set(to, indegree.get(to) + 1);
    }
  }
  const order = [];
  const placed = new Set();
  const queue = [];
  for (const [from, deg] of indegree.entries()) {
    if (deg === 0) queue.push(from);
  }
  const drain = () => {
    for (let at = 0; at < queue.length; at += 1) {
      const name = queue[at];
      if (placed.has(name)) continue;
      placed.add(name);
      order.push(name);
      for (const next of callees.get(name) ?? []) {
        if (next === name || !indegree.has(next) || placed.has(next)) continue;
        const left = indegree.get(next) - 1;
        indegree.set(next, left);
        if (left === 0) queue.push(next);
      }
    }
  };
  drain();
  // Remaining callers belong to cycles: break each cycle in declaration order.
  for (const from of callees.keys()) {
    if (placed.has(from)) continue;
    queue.push(from);
    drain();
  }
  return order.map((from) => ({ from, to: callees.get(from) }));
}

/** Where a flag or a name is, as a reader writes it; null when no file is named. */
function leveragePlaceText(place) {
  if (!place) return null;
  return place.line == null ? place.path : `${place.path}:${place.line}`;
}
