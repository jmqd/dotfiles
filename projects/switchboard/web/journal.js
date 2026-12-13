"use strict";

// What the Journal view reckons, shared by `app.js` and its tests: model
// spend summed by the user's local days, and the sessions of each day.

/** A sum of model calls with nothing in it, shaped as the graph's `SpendTally`. */
function zeroTally() {
  return { calls: 0, uncosted: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, costMicros: 0 };
}

/** Adds the counts of `tally` to `sum`. */
function addTally(sum, tally) {
  for (const key of Object.keys(sum)) sum[key] += tally[key];
  return sum;
}

/**
 * Whether a cost leaves something out: calls whose transcript records no
 * cost, or transcripts whose calls were not read at all.
 */
function spendPartial(tally, unreadTranscripts) {
  return tally.uncosted > 0 || unreadTranscripts > 0;
}

/** Dollars of `micros`, to the cent; a cost under a cent is not shown as none. */
function dollars(micros) {
  if (micros > 0 && micros < 10_000) return "<$0.01";
  return `$${(micros / 1e6).toFixed(2)}`;
}

const countOf = (n, noun) => `${n} ${noun}${n === 1 ? "" : "s"}`;

/**
 * A tally in a few words: what its calls cost, then the calls whose cost no
 * transcript recorded and the transcripts not read, so a cost that leaves
 * calls out never reads as the whole.
 */
function spendText(tally, unreadTranscripts) {
  const missing = [
    tally.uncosted > 0 && countOf(tally.uncosted, "uncosted call"),
    unreadTranscripts > 0 && `${countOf(unreadTranscripts, "transcript")} not read`,
  ].filter(Boolean);
  const cost = (tally.costMicros > 0 || missing.length === 0) && dollars(tally.costMicros);
  return [cost, ...missing].filter(Boolean).join(" + ");
}

function tokenCount(n) {
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
  return String(n);
}

/** A tally's calls and tokens, and what its cost leaves out, for a hover text. */
function spendTitle(tally, unreadTranscripts) {
  const tokens = [
    [tally.input, "input"],
    [tally.output, "output"],
    [tally.cacheRead, "cache read"],
    [tally.cacheWrite, "cache write"],
  ]
    .filter(([n]) => n > 0)
    .map(([n, what]) => `${tokenCount(n)} ${what}`);
  return [
    `${countOf(tally.calls, "model call")}${tokens.length > 0 ? `: ${tokens.join(", ")} tokens` : ""}`,
    tally.uncosted > 0 && `The cost leaves out ${countOf(tally.uncosted, "call")} whose transcript records no cost.`,
    unreadTranscripts > 0 &&
      `${countOf(unreadTranscripts, "transcript")} of the session or its subagents could not be read, so their calls are not counted.`,
  ]
    .filter(Boolean)
    .join("\n");
}

/** The local calendar date of Unix ms `ms`, as `YYYY-MM-DD`. */
function localDate(ms) {
  const d = new Date(ms);
  const two = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}

/**
 * Unix ms of the first local midnight at or after `days` × 24 hours before
 * `now`: where the history window, which reaches back that long, covers
 * whole local days. The window is a span of hours, so this holds across a
 * change of daylight saving time.
 */
function journalWindowStart(now, days) {
  const edge = now - days * 86_400_000;
  const midnight = new Date(edge);
  midnight.setHours(0, 0, 0, 0);
  if (midnight.getTime() < edge) {
    midnight.setDate(midnight.getDate() + 1);
    midnight.setHours(0, 0, 0, 0);
  }
  return midnight.getTime();
}

/**
 * Whether the time zone is a part of an hour off UTC on local `date`
 * (`YYYY-MM-DD`), so a UTC hour of spend can straddle its midnight.
 */
function offsetSplitsHours(date) {
  const [y, m, d] = date.split("-").map(Number);
  return [new Date(y, m - 1, d), new Date(y, m - 1, d, 23, 59)].some((at) => at.getTimezoneOffset() % 60 !== 0);
}

/** Sums `tally` and `unreadTranscripts` into the entry of `map` under `key`, made by `make` when new. */
function sumInto(map, key, make, tally, unreadTranscripts) {
  let entry = map.get(key);
  if (!entry) {
    entry = { ...make(), tally: zeroTally(), unreadTranscripts: 0 };
    map.set(key, entry);
  }
  addTally(entry.tally, tally);
  entry.unreadTranscripts += unreadTranscripts;
}

/** Entries of a sum map, the costliest first, then the most called. */
function costliest(map) {
  return [...map.values()].sort(
    (a, b) => b.tally.costMicros - a.tally.costMicros || b.tally.calls - a.tally.calls,
  );
}

/**
 * The days of the journal, newest first: today, and each local day from
 * `since` (Unix ms) on which a session made model calls, began, or last
 * wrote its transcript. A day lists those sessions, the last written
 * first, each with what it spent that day, and sums the day's spend by
 * provider and model and by workstream. Spend rows are UTC hours, each
 * counted on the local day its start falls on; a row with no hour counts
 * on the day the transcript was last written. A session with transcripts
 * not read counts them on each of its days, since which days they cover
 * is not known.
 *
 * `entries` are `{ session, scope }`, live ones first, so a closed copy of
 * a session listed live is skipped. `workstreamName(id)` names a
 * workstream, or is null when none goes by that id.
 */
function journalDays(entries, { now, since, workstreamName }) {
  const blankDay = (date) => ({
    date,
    sessions: [],
    total: zeroTally(),
    unreadTranscripts: 0,
    byModel: new Map(),
    byWorkstream: new Map(),
  });
  const today = localDate(now);
  const days = new Map([[today, blankDay(today)]]);
  const seen = new Set();

  for (const { session, scope } of entries) {
    if (seen.has(session.id)) continue;
    seen.add(session.id);
    // Local date -> the session's spend rows on it.
    const active = new Map();
    const touch = (ms) => {
      if (!Number.isFinite(ms) || ms < since) return null;
      const date = localDate(ms);
      if (!active.has(date)) active.set(date, []);
      return active.get(date);
    };
    touch(Date.parse(session.created ?? ""));
    touch(session.modified);
    for (const row of session.spend?.rows ?? []) {
      touch(row.hourStart === null ? session.modified : row.hourStart * 1000)?.push(row);
    }

    const unread = session.spend?.unreadTranscripts ?? 0;
    const stream = session.workstreamId ?? "";
    for (const [date, rows] of active) {
      if (!days.has(date)) days.set(date, blankDay(date));
      const bucket = days.get(date);
      const tally = zeroTally();
      for (const row of rows) {
        addTally(tally, row);
        sumInto(
          bucket.byModel,
          `${row.provider ?? ""}\n${row.model ?? ""}`,
          () => ({ provider: row.provider, model: row.model }),
          row,
          0,
        );
      }
      const spent = rows.length > 0 || unread > 0;
      if (spent) {
        addTally(bucket.total, tally);
        bucket.unreadTranscripts += unread;
        sumInto(
          bucket.byWorkstream,
          stream,
          () => ({ id: stream || null, name: (stream && workstreamName(stream)) || null }),
          tally,
          unread,
        );
      }
      bucket.sessions.push({ session, scope, tally: spent ? tally : null, unreadTranscripts: unread });
    }
  }

  return [...days.values()]
    .sort((a, b) => (a.date < b.date ? 1 : a.date > b.date ? -1 : 0))
    .map((bucket) => ({
      ...bucket,
      sessions: bucket.sessions.sort((a, b) => b.session.modified - a.session.modified),
      byModel: costliest(bucket.byModel),
      byWorkstream: costliest(bucket.byWorkstream),
    }));
}
