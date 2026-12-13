"use strict";

// What the Record view reckons, shared by `app.js` and its tests: model
// spend summed by the user's local days, and the sessions of each day.

/** A sum of model calls, as the graph's `SpendTally` with its zeros kept. */
function emptyTally() {
  return { calls: 0, uncosted: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, costMicros: 0 };
}

/** Adds the counts of `tally`, which leaves zeros out, to `sum`. */
function addTally(sum, tally) {
  for (const key of Object.keys(sum)) sum[key] += tally[key] ?? 0;
  return sum;
}

/** Whether a tally counts anything at all. */
function tallied(tally) {
  return tally.calls > 0 || tally.costMicros > 0;
}

/** Dollars of `micros`, to the cent; a cost under a cent is not shown as none. */
function dollars(micros) {
  if (micros > 0 && micros < 10_000) return "<$0.01";
  return `$${(micros / 1e6).toFixed(2)}`;
}

/**
 * A tally in a few words: what its calls cost, then the calls whose cost no
 * transcript recorded, so a cost that leaves calls out never reads as the
 * whole.
 */
function spendText(graphTally) {
  const tally = addTally(emptyTally(), graphTally);
  const uncosted = tally.uncosted > 0 && `${tally.uncosted} uncosted call${tally.uncosted === 1 ? "" : "s"}`;
  if (uncosted && tally.costMicros === 0) return uncosted;
  return uncosted ? `${dollars(tally.costMicros)} + ${uncosted}` : dollars(tally.costMicros);
}

function tokenCount(n) {
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
  return String(n);
}

/** A tally's calls and tokens, for a hover text. */
function spendTitle(graphTally) {
  const tally = addTally(emptyTally(), graphTally);
  const tokens = [
    [tally.input, "input"],
    [tally.output, "output"],
    [tally.cacheRead, "cache read"],
    [tally.cacheWrite, "cache write"],
  ]
    .filter(([n]) => n > 0)
    .map(([n, what]) => `${tokenCount(n)} ${what}`);
  return [
    `${tally.calls} model call${tally.calls === 1 ? "" : "s"}${tokens.length > 0 ? `: ${tokens.join(", ")} tokens` : ""}`,
    tally.uncosted > 0 &&
      `The cost leaves out ${tally.uncosted} call${tally.uncosted === 1 ? "" : "s"} whose transcript records no cost.`,
  ]
    .filter(Boolean)
    .join("\n");
}

/** The local calendar day of Unix ms `ms`, as `YYYY-MM-DD`. */
function localDay(ms) {
  const d = new Date(ms);
  const two = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}

/** Unix ms of the local midnight that begins the day `days` before `now`. */
function localDayStart(now, days) {
  const d = new Date(now);
  d.setDate(d.getDate() - days);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** Sums `tally` into the entry of `map` under `key`, made by `make` when new. */
function sumInto(map, key, make, tally) {
  let entry = map.get(key);
  if (!entry) {
    entry = { ...make(), tally: emptyTally() };
    map.set(key, entry);
  }
  addTally(entry.tally, tally);
}

/** Entries of a sum map, the costliest first, then the most called. */
function costliest(map) {
  return [...map.values()].sort(
    (a, b) => b.tally.costMicros - a.tally.costMicros || b.tally.calls - a.tally.calls,
  );
}

/**
 * The days of the record, newest first: today, and each local day from
 * `since` (Unix ms) on which a session made model calls, began, or last
 * wrote its transcript. A day lists those sessions, the last written
 * first, each with what it spent that day, and sums the day's spend by
 * provider and model and by workstream. Spend rows are UTC hours, each
 * counted on the local day its start falls on; a row with no hour counts
 * on the day the transcript was last written.
 *
 * `entries` are `{ session, scope }`, live ones first, so a closed copy of
 * a session listed live is skipped. `workstreamName(id)` names a
 * workstream, or is null when none goes by that id.
 */
function recordDays(entries, { now, since, workstreamName }) {
  const blankDay = (day) => ({ day, sessions: [], total: emptyTally(), byModel: new Map(), byWorkstream: new Map() });
  const today = localDay(now);
  const days = new Map([[today, blankDay(today)]]);
  const seen = new Set();

  for (const { session, scope } of entries) {
    if (seen.has(session.id)) continue;
    seen.add(session.id);
    // Day -> the session's spend rows on it.
    const active = new Map();
    const touch = (ms) => {
      if (!Number.isFinite(ms) || ms < since) return null;
      const day = localDay(ms);
      if (!active.has(day)) active.set(day, []);
      return active.get(day);
    };
    touch(Date.parse(session.created ?? ""));
    touch(session.modified);
    for (const row of session.spend?.rows ?? []) {
      touch(row.hourStart === undefined ? session.modified : row.hourStart * 1000)?.push(row);
    }

    const stream = session.workstreamId ?? "";
    for (const [day, rows] of active) {
      if (!days.has(day)) days.set(day, blankDay(day));
      const record = days.get(day);
      const spend = emptyTally();
      for (const row of rows) {
        addTally(spend, row);
        sumInto(
          record.byModel,
          `${row.provider ?? ""}\n${row.model ?? ""}`,
          () => ({ provider: row.provider ?? null, model: row.model ?? null }),
          row,
        );
      }
      if (rows.length > 0) {
        addTally(record.total, spend);
        sumInto(
          record.byWorkstream,
          stream,
          () => ({ id: stream || null, name: (stream && workstreamName(stream)) || null }),
          spend,
        );
      }
      record.sessions.push({ session, scope, spend: rows.length > 0 ? spend : null });
    }
  }

  return [...days.values()]
    .sort((a, b) => (a.day < b.day ? 1 : a.day > b.day ? -1 : 0))
    .map((record) => ({
      ...record,
      sessions: record.sessions.sort((a, b) => b.session.modified - a.session.modified),
      byModel: costliest(record.byModel),
      byWorkstream: costliest(record.byWorkstream),
    }));
}
