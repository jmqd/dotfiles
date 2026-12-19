"use strict";

// What a key means in the leader menu (`SPC`). Nothing here touches the
// page, so the rules are tested under Node.

/**
 * What `key` does after `chord` was typed since SPC; `chord` is "" at the
 * root of the menu. `bindings` maps a chord, its keys joined by spaces, to a
 * command. Null when the key means nothing there. Otherwise:
 *
 *   run    the command the chord is bound to, or null
 *   open   the chord, when longer ones begin with it, or null
 *
 * A chord with both runs at once and leaves the menu open on what can
 * follow it. Waiting to see whether more keys come would hold back a
 * command that is bound on its own, and the menu says what the next key
 * would do.
 */
function leaderStep(bindings, chord, key) {
  const typed = chord ? `${chord} ${key}` : key;
  const run = Object.hasOwn(bindings, typed) && bindings[typed] ? bindings[typed] : null;
  const prefix = `${typed} `;
  const open = Object.keys(bindings).some(
    (bound) => Boolean(bindings[bound]) && bound.startsWith(prefix) && bound.length > prefix.length,
  )
    ? typed
    : null;
  return run || open ? { run, open } : null;
}

/**
 * The keys that mean something after `chord`, in the order of `bindings`:
 * each with the command it runs, or null, and whether more keys can follow
 * it.
 */
function leaderRows(bindings, chord) {
  const lead = chord ? `${chord} ` : "";
  const rows = new Map();
  for (const [bound, command] of Object.entries(bindings)) {
    if (!command || !bound.startsWith(lead) || bound.length === lead.length) continue;
    const rest = bound.slice(lead.length);
    // Keys are joined by spaces, and SPC is itself the key " ".
    if (rest[0] === " " && rest.length > 1 && rest[1] !== " ") continue;
    const end = rest[0] === " " ? 1 : rest.indexOf(" ");
    const key = end === -1 ? rest : rest.slice(0, end);
    const hasMore = key.length < rest.length;
    if (hasMore && rest.length <= key.length + 1) continue;
    const row = rows.get(key) ?? { key, run: null, more: false };
    if (!hasMore) row.run = command;
    else row.more = true;
    rows.set(key, row);
  }
  return [...rows.values()];
}
