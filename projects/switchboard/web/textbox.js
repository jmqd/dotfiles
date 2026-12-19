// The one text box of the page. Everything that is typed is typed into one
// of these, so the keys, the look and the hints are the same everywhere:
//
//   Enter          does what the box is for (send, filter, review…)
//   Ctrl+Enter     does the second thing a box is for, when it has one
//   Shift+Enter    starts a new line, in a box that holds several
//   Esc            leaves the box
//   →              takes the suggestion shown in grey after what is typed
//   ↓ ↑            show another suggestion, when there are several
//   ↑ ↓            on the first or last line, step through what was sent
//                  before, in a box that keeps a history
//
// A box may also complete the word at the caret, such as an @-mention. The
// completions are listed while that word is typed: ↓ and ↑ choose among
// them, Enter or Tab takes one, and Esc closes the list.
//
// The first half is the logic and touches no page: which suggestion shows,
// and what a key does. The second half draws the box.

/**
 * The suggestions `text` could still become: those it is the start of, case
 * aside, in the order they were given. A suggestion is one line, so text
 * of several lines has none.
 */
function textBoxCandidates(suggestions, text) {
  if (text.includes("\n")) return [];
  const typed = text.toLowerCase();
  return suggestions.filter(
    (suggestion) => suggestion.length > text.length && suggestion.toLowerCase().startsWith(typed),
  );
}

/**
 * The suggestion shown in grey after `text`, or null when none fits.
 * `picked` is the suggestion last chosen with the arrow keys: it stays for
 * as long as it still fits, and the likeliest shows otherwise. `rest` is
 * the part still to be typed and `at` its place among `candidates`.
 */
function textBoxGhost(suggestions, text, picked) {
  const candidates = textBoxCandidates(suggestions, text);
  if (candidates.length === 0) return null;
  const at = Math.max(0, candidates.indexOf(picked));
  return { candidates, at, full: candidates[at], rest: candidates[at].slice(text.length) };
}

/**
 * What a key does in a box, or null when the box leaves it to the browser
 * and to the page.
 *
 * `box` is `{submits, also, keeps, ghost, menu, history}`: whether Enter
 * and Ctrl+Enter are for something, whether what was typed is to be kept
 * from an Esc, the suggestion on show, which is there only while the caret
 * stands at the end of the text, the list of completions on show as
 * `{count, at}`, and as `{earlier, later}` whether the history has an
 * entry to step to above the caret and below it. `key` is `{key, shift,
 * ctrl, alt, meta, composing}`.
 *
 * A list of completions takes the keys that choose from it before anything
 * else does: Esc closes the list and leaves the box as it is. A suggestion
 * takes the arrows before the history does.
 */
function textBoxAction(box, key) {
  // An input method is still putting a character together.
  if (key.composing) return null;
  const chord = key.ctrl || key.meta;
  if (box.menu) {
    if (key.key === "Escape") return "menuClose";
    if (!chord && !key.alt && !key.shift) {
      if (key.key === "ArrowDown") return "menuNext";
      if (key.key === "ArrowUp") return "menuPrevious";
      if (key.key === "Enter" || key.key === "Tab") return "menuTake";
    }
  }
  // Kept text is left in the box rather than thrown away with what it stands in.
  if (key.key === "Escape") return box.keeps ? "leave" : "cancel";
  if (key.alt) return null;
  if (chord) return key.key === "Enter" && !key.shift && box.also ? "also" : null;
  if (key.key === "Enter") return !key.shift && box.submits ? "submit" : null;
  if (key.shift) return null;
  if (box.ghost) {
    if (key.key === "ArrowRight") return "take";
    if (key.key === "ArrowDown" && box.ghost.at < box.ghost.candidates.length - 1) return "next";
    if (key.key === "ArrowUp" && box.ghost.at > 0) return "previous";
  }
  if (key.key === "ArrowUp" && box.history?.earlier) return "earlier";
  if (key.key === "ArrowDown" && box.history?.later) return "later";
  return null;
}

/**
 * Where the history stands for a box holding `text` with the selection
 * from `start` to `end`, as `{earlier, later}` for the arrows to step to,
 * or null when the box keeps none. `count` entries are kept, and `at` is
 * the one on show, or null while what was typed is. An arrow steps only
 * from the line it would otherwise leave the box from, so it still moves
 * the caret between the lines of what is shown.
 */
function textBoxHistory(text, start, end, count, at) {
  if (count === 0) return null;
  const collapsed = start === end;
  const firstLine = collapsed && !text.slice(0, start).includes("\n");
  const lastLine = collapsed && !text.slice(end).includes("\n");
  return {
    earlier: firstLine && (at === null || at > 0),
    later: lastLine && at !== null,
  };
}

/** The completion `step` places from the one chosen, stopping at the first and the last. */
function textBoxMenuStep(menu, step) {
  return Math.min(menu.count - 1, Math.max(0, menu.at + step));
}

/**
 * The keys a box answers to now, as `[key, what it does]`, for the line of
 * hints under it. `box` is `{lines, submit, also, cancel, extra, ghost,
 * menu, history}`, where `submit`, `also` and `cancel` say in a word what
 * Enter, Ctrl+Enter and Esc are for, and `extra` holds hints of the box's
 * own. While completions are listed, only their keys are named.
 */
function textBoxHints(box) {
  if (box.menu) {
    return [
      ["↓ ↑", "choose"],
      ["Enter", "take it"],
      ["Esc", "close the list"],
    ];
  }
  const hints = [];
  if (box.ghost) {
    hints.push(["→", "take the suggestion"]);
    if (box.ghost.candidates.length > 1) hints.push(["↓ ↑", "other suggestions"]);
  }
  const history = !box.ghost && box.history;
  if (history && (history.earlier || history.later)) {
    const keys = [history.earlier && "↑", history.later && "↓"].filter(Boolean).join(" ");
    hints.push([keys, "history"]);
  }
  hints.push(...(box.extra ?? []));
  if (box.submit) hints.push(["Enter", box.submit]);
  if (box.also) hints.push(["Ctrl+Enter", box.also]);
  // Where Enter is for nothing it is the new line itself.
  if (box.lines === "many" && box.submit) hints.push(["Shift+Enter", "new line"]);
  hints.push(["Esc", box.cancel]);
  return hints;
}

/**
 * How each suggestion is reached from the one on show: `→` for that one,
 * and as many `↓` or `↑` as it lies below or above it.
 */
function textBoxReach(ghost) {
  return ghost.candidates.map((suggestion, index) => ({
    suggestion,
    picked: index === ghost.at,
    keys: index === ghost.at ? "→" : (index > ghost.at ? "↓" : "↑").repeat(Math.abs(index - ghost.at)),
  }));
}

/** Text as one line: what a paste of several lines becomes in a one-line box. */
function textBoxOneLine(text) {
  return text
    .replace(/^[ \t]*[\r\n]+|[\r\n]+[ \t]*$/g, "")
    .replace(/\s*[\r\n]+\s*/g, " ");
}

// Names each box's list of completions, which its options are named after.
let textBoxCount = 0;

// --- Drawing ---

/**
 * Makes a text box.
 *
 * Options:
 *   lines        "one" (default) or "many"
 *   rows         rows a "many" box shows before it scrolls (default 2)
 *   id           id of the field itself
 *   label        what is typed here, for a reader that cannot see the box
 *   placeholder  shown while the box is empty and suggests nothing
 *   value        what the box holds at first
 *   maxLength    characters the box takes
 *   bare         the box has no border of its own: it stands in a bar that has
 *   submit       what Enter does, in a word; absent when Enter does nothing
 *   also         a second thing the box does, on Ctrl+Enter, as `{label, run}`
 *   cancel       what Esc does, in a word (default "leave")
 *   hints        hints of the box's own, as `[key, what it does]` pairs
 *   complete(text, caret)
 *                what could complete the word at the caret, as `{items,
 *                take}`, or null when nothing there can be completed. Each
 *                of `items` is `{token, label, badge, hint, note}`, where
 *                `hint` says what follows the token and `note`, shown on
 *                a line of its own, says more, and `take(item)` gives the
 *                text with it put in, as `{text, caret}`.
 *   over         completions are listed over what stands above the box,
 *                not under it: for a box at the foot of the page
 *   keeps()      whether what is typed is worth keeping now; while the box
 *                holds other than what it held at first, Esc then only
 *                leaves the box
 *   history()    what was sent from the box before, oldest first, for ↑
 *                and ↓ to step through; held as it was at the first ↑
 *                until the box is typed in or set
 *   onSubmit(text), onCancel(), onInput(text), onFocus(), onBlur()
 *
 * The box stops a key it acts on from reaching the page, except Esc that
 * leaves the box, which the page also answers by leaving whatever the box
 * stands in. A box that keeps what was typed stops that Esc too, so a second
 * Esc is needed to leave what it stands in.
 *
 * Returns `{node, input, foot, value, set, focus, suggest, status,
 * refresh}`: the element to place, the field itself, the line under it,
 * where the place the box stands in may put controls of its own, and what
 * reads and changes the box.
 */
function createTextBox(options) {
  const lines = options.lines === "many" ? "many" : "one";
  const make = (tag, className) => {
    const node = document.createElement(tag);
    node.className = className;
    return node;
  };

  const input = make("textarea", "textbox-input");
  input.rows = lines === "many" ? (options.rows ?? 2) : 1;
  input.spellcheck = lines === "many";
  input.autocapitalize = "off";
  input.setAttribute("autocomplete", "off");
  if (lines === "one") input.wrap = "off";
  if (options.id) input.id = options.id;
  if (options.label) input.setAttribute("aria-label", options.label);
  if (options.maxLength) input.maxLength = options.maxLength;
  const initialValue = options.value ?? "";
  input.value = lines === "one" && /[\r\n]/.test(initialValue) ? textBoxOneLine(initialValue) : initialValue;

  const typed = make("span", "textbox-typed");
  const rest = make("span", "textbox-rest");
  const mirror = make("div", "textbox-mirror");
  mirror.setAttribute("aria-hidden", "true");
  mirror.append(typed, rest);
  const field = make("div", "textbox-field");
  field.append(mirror, input);

  const listed = make("ul", "textbox-menu");
  textBoxCount += 1;
  listed.id = `textbox-menu-${textBoxCount}`;
  listed.setAttribute("role", "listbox");
  listed.setAttribute("aria-label", options.label ? `${options.label} completions` : "Completions");
  listed.hidden = true;
  // A box that completes words is a combobox whose popup is the list.
  if (options.complete) {
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-autocomplete", "list");
    input.setAttribute("aria-controls", listed.id);
    input.setAttribute("aria-expanded", "false");
  }
  const offered = make("ul", "textbox-suggestions");
  const said = make("span", "textbox-status");
  said.id = `textbox-status-${textBoxCount}`;
  said.setAttribute("role", "status");
  const hints = make("span", "textbox-hints");
  const foot = make("div", "textbox-foot");
  foot.append(said, hints);

  const classes = ["textbox", `is-${lines}`, options.bare && "is-bare", options.over && "is-over"];
  const node = make("div", classes.filter(Boolean).join(" "));
  node.append(field, listed, offered, foot);

  let suggestions = [];
  let picked = null;
  let ghost = null;
  let placeholder = options.placeholder ?? "";
  // The completions on show, as `{items, take, at}`.
  let menu = null;
  // Esc closed the list: it stays closed until something more is typed.
  let menuShut = false;
  // Signatures of the last rendered lists so unchanged caret moves skip DOM rebuilds.
  let lastMenuItemsSig = null;
  let lastMenuAt = -1;
  let lastOfferedSig = null;
  let lastHintsSig = null;
  // Snapshot of the input state at the last draw so no-op keyups skip work.
  let lastInputState = null;
  // Stepping through the history, as `{list, at, draft}`: the history as it
  // was at the first ↑, the entry on show, and what was typed before it.
  let recalled = null;

  /** The suggestion that fits what the box holds, while the caret stands at the end of it. */
  const shown = () => {
    const text = input.value;
    const atEnd = input.selectionStart === text.length && input.selectionEnd === text.length;
    const live = document.activeElement === input && atEnd && !input.disabled && !menu;
    return live ? textBoxGhost(suggestions, text, picked) : null;
  };

  const first = input.value;
  /** Whether an Esc now would only leave the box, to keep what was typed in it. */
  const keeping = () =>
    document.activeElement === input && input.value !== first && Boolean(options.keeps?.());

  /** Where the history stands for the caret now, or null when the box keeps none. */
  const historyNow = () => {
    if (!options.history || document.activeElement !== input || input.disabled) return null;
    const count = recalled ? recalled.list.length : options.history().length;
    return textBoxHistory(input.value, input.selectionStart, input.selectionEnd, count, recalled?.at ?? null);
  };

  /** What completes the word at the caret now, keeping the choice made among it. */
  const completing = () => {
    const caret = input.selectionStart;
    const live = document.activeElement === input && !input.disabled && caret === input.selectionEnd && !menuShut;
    const found = live && options.complete ? options.complete(input.value, caret) : null;
    if (!found || found.items.length === 0) return null;
    const prevToken = menu?.items[menu.at]?.token;
    const preserved = prevToken !== undefined ? found.items.findIndex((item) => item.token === prevToken) : -1;
    const at = preserved >= 0 ? preserved : menu ? Math.min(menu.at, found.items.length - 1) : 0;
    return { ...found, at };
  };

  /** Puts in the completion `item`, as the mouse or a key chose it. */
  const takeFromMenu = (item) => {
    const put = menu.take(item);
    menu = null;
    recalled = null;
    picked = null;
    input.value = lines === "one" && /[\r\n]/.test(put.text) ? textBoxOneLine(put.text) : put.text;
    const caret = Math.min(put.caret, input.value.length);
    input.setSelectionRange(caret, caret);
    input.focus();
    draw();
    options.onInput?.(input.value);
  };

  /** Shows what the box holds now: completions, the grey suggestion, the others, and the hints. */
  const draw = () => {
    // Read scroll geometry before DOM mutations to avoid forced synchronous reflow.
    const scrollTop = input.scrollTop;
    const scrollLeft = input.scrollLeft;
    const text = input.value;
    lastInputState = `${text.length}:${input.selectionStart}:${input.selectionEnd}:${text}`;
    ghost = shown();
    const nextRest = ghost ? ghost.rest : "";
    const nextPlaceholder = ghost ? "" : placeholder;
    if (typed.textContent !== text) typed.textContent = text;
    if (rest.textContent !== nextRest) rest.textContent = nextRest;
    // The placeholder would lie over a suggestion shown in an empty box.
    if (input.placeholder !== nextPlaceholder) input.placeholder = nextPlaceholder;
    if (mirror.scrollTop !== scrollTop) mirror.scrollTop = scrollTop;
    if (mirror.scrollLeft !== scrollLeft) mirror.scrollLeft = scrollLeft;

    const menuItemsSig = menu
      ? JSON.stringify(
          menu.items.map((item) => [item.token, item.label, item.badge ?? "", item.hint ?? "", item.note ?? ""]),
        )
      : "";
    const nextMenuAt = menu ? menu.at : -1;
    if (menuItemsSig !== lastMenuItemsSig) {
      lastMenuItemsSig = menuItemsSig;
      lastMenuAt = nextMenuAt;
      listed.replaceChildren(
        ...(menu ? menu.items : []).map((item, index) => {
          const row = make("li", index === menu.at ? "is-picked" : "");
          row.id = `${listed.id}-${index}`;
          row.setAttribute("role", "option");
          row.setAttribute("aria-selected", String(index === menu.at));
          // The token, its hint and the badge keep to one line; the note
          // goes under them, so a narrow list squeezes neither.
          const line = make("span", "textbox-menu-line");
          const token = make("span", "textbox-menu-token");
          token.textContent = item.token;
          line.append(token);
          if (item.hint) {
            const hint = make("span", "textbox-menu-hint");
            hint.textContent = item.hint;
            line.append(hint);
          }
          const label = make("strong", "textbox-menu-label");
          label.textContent = item.label;
          line.append(label);
          if (item.badge) {
            const badge = make("span", "grey-pill textbox-menu-badge");
            badge.textContent = item.badge;
            line.append(badge);
          }
          row.append(line);
          if (item.note) {
            const note = make("span", "textbox-menu-note");
            note.textContent = item.note;
            row.append(note);
          }
          // Before the field loses the caret to the press.
          row.addEventListener("mousedown", (e) => {
            e.preventDefault();
            if (menu?.items[index]) takeFromMenu(menu.items[index]);
          });
          return row;
        }),
      );
      listed.hidden = !menu;
      if (options.complete) input.setAttribute("aria-expanded", String(Boolean(menu)));
      if (menu) {
        input.setAttribute("aria-activedescendant", `${listed.id}-${menu.at}`);
        listed.querySelector(".is-picked")?.scrollIntoView({ block: "nearest" });
      } else {
        input.removeAttribute("aria-activedescendant");
      }
    } else if (menu && nextMenuAt !== lastMenuAt) {
      // Only the highlighted index changed: update classes in place without rebuilding rows.
      const prevRow = listed.children?.[lastMenuAt];
      if (prevRow) {
        prevRow.className = "";
        prevRow.setAttribute("aria-selected", "false");
      }
      const nextRow = listed.children?.[nextMenuAt];
      if (nextRow) {
        nextRow.className = "is-picked";
        nextRow.setAttribute("aria-selected", "true");
        nextRow.scrollIntoView({ block: "nearest" });
      }
      lastMenuAt = nextMenuAt;
      input.setAttribute("aria-activedescendant", `${listed.id}-${menu.at}`);
    }

    const offeredRows = ghost && ghost.candidates.length > 1 ? textBoxReach(ghost) : [];
    const offeredSig = offeredRows.length > 0 ? JSON.stringify(offeredRows) : "";
    if (offeredSig !== lastOfferedSig) {
      lastOfferedSig = offeredSig;
      offered.replaceChildren(
        ...offeredRows.map((row) => {
          const item = make("li", row.picked ? "is-picked" : "");
          const keys = make("kbd", "");
          keys.textContent = row.keys;
          item.append(keys, row.suggestion);
          item.addEventListener("mousedown", (e) => {
            e.preventDefault();
            set(row.suggestion);
            input.focus();
            options.onInput?.(input.value);
          });
          return item;
        }),
      );
      offered.hidden = offeredRows.length === 0;
    }

    const box = {
      lines,
      submit: options.submit,
      also: options.also?.label,
      cancel: keeping() ? "leave" : (options.cancel ?? "leave"),
      extra: options.hints,
      ghost,
      menu: menu && { count: menu.items.length, at: menu.at },
      history: historyNow(),
    };
    const nextHints = textBoxHints(box);
    const hintsSig = JSON.stringify(nextHints);
    if (hintsSig !== lastHintsSig) {
      lastHintsSig = hintsSig;
      // Each key stays with what it does when the line breaks.
      hints.replaceChildren(
        ...nextHints.map(([key, does]) => {
          const hint = make("span", "textbox-hint");
          const cap = make("kbd", "");
          cap.textContent = key;
          hint.append(cap, ` ${does}`);
          return hint;
        }),
      );
    }
  };

  /** Shows `text` with the caret at its end, keeping the place in the history. */
  const put = (text) => {
    const clean = lines === "one" && /[\r\n]/.test(text) ? textBoxOneLine(text) : text;
    input.value = clean;
    input.setSelectionRange(clean.length, clean.length);
    picked = null;
    menu = null;
    draw();
  };

  const set = (text) => {
    recalled = null;
    menuShut = false;
    put(text);
  };

  input.addEventListener("input", () => {
    if (lines === "one" && /[\r\n]/.test(input.value)) {
      const caret = input.selectionStart;
      const before = textBoxOneLine(input.value.slice(0, caret));
      input.value = before + textBoxOneLine(input.value.slice(caret));
      input.setSelectionRange(before.length, before.length);
    }
    // What is typed now is the text of the box, wherever it came from.
    recalled = null;
    // Completions are listed for a word as it is typed.
    menuShut = false;
    menu = completing();
    draw();
    options.onInput?.(input.value);
  });
  input.addEventListener("keydown", (e) => {
    const key = {
      key: e.key,
      shift: e.shiftKey,
      ctrl: e.ctrlKey,
      alt: e.altKey,
      meta: e.metaKey,
      composing: e.isComposing,
    };
    // Read afresh: a held arrow key moves the caret without a redraw.
    ghost = shown();
    const box = {
      submits: Boolean(options.onSubmit),
      also: Boolean(options.also),
      keeps: keeping(),
      ghost,
      menu: menu && { count: menu.items.length, at: menu.at },
      history: historyNow(),
    };
    const action = textBoxAction(box, key);
    // A one-line box never takes a line break, whatever Enter is for.
    if (lines === "one" && e.key === "Enter" && !e.isComposing) e.preventDefault();
    if (action === null) return;
    if (action === "cancel") {
      options.onCancel?.();
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    switch (action) {
      case "submit":
        options.onSubmit(input.value);
        break;
      case "leave":
        input.blur();
        break;
      case "also":
        options.also.run();
        break;
      case "take":
        set(ghost.full);
        options.onInput?.(input.value);
        break;
      case "next":
        picked = ghost.candidates[ghost.at + 1];
        draw();
        break;
      case "previous":
        picked = ghost.candidates[ghost.at - 1];
        draw();
        break;
      case "menuNext":
        menu.at = textBoxMenuStep(box.menu, 1);
        draw();
        break;
      case "menuPrevious":
        menu.at = textBoxMenuStep(box.menu, -1);
        draw();
        break;
      case "menuTake":
        takeFromMenu(menu.items[menu.at]);
        break;
      case "menuClose":
        menu = null;
        menuShut = true;
        draw();
        break;
      case "earlier":
        if (!recalled) {
          const list = options.history();
          recalled = { list, at: list.length, draft: input.value };
        }
        recalled.at -= 1;
        put(recalled.list[recalled.at]);
        options.onInput?.(input.value);
        break;
      case "later": {
        recalled.at += 1;
        const { list, at, draft } = recalled;
        // Past the newest entry stands what was typed before the first ↑.
        if (at === list.length) recalled = null;
        put(at === list.length ? draft : list[at]);
        options.onInput?.(input.value);
        break;
      }
      default:
        throw new Error(`unknown text box action ${action}`);
    }
  });
  // The caret moves without the text changing. A suggestion shows only
  // while the caret stands at the end, and a list of completions only
  // while it stands in the word they complete.
  for (const moved of ["keyup", "mouseup", "select"]) {
    input.addEventListener(moved, () => {
      const stateKey = `${input.value.length}:${input.selectionStart}:${input.selectionEnd}:${input.value}`;
      if (moved === "keyup" && stateKey === lastInputState) return;
      if (menu) menu = completing();
      draw();
    });
  }
  input.addEventListener("scroll", () => {
    mirror.scrollTop = input.scrollTop;
    mirror.scrollLeft = input.scrollLeft;
  });
  input.addEventListener("focus", () => {
    draw();
    options.onFocus?.();
  });
  input.addEventListener("blur", () => {
    menu = null;
    menuShut = false;
    draw();
    options.onBlur?.();
  });
  draw();

  return {
    node,
    input,
    foot,
    value: () => input.value,
    set,
    focus: () => input.focus(),
    /** Shows `text` while the box is empty, in place of what it showed. */
    placeholder: (text) => {
      placeholder = text;
      draw();
    },
    /** Offers `list`, the likeliest first, as what the box might be meant to hold. */
    suggest: (list) => {
      suggestions = [...new Set(list)];
      picked = null;
      draw();
    },
    /** Says `text` under the box; `tone` is "bad" for what went wrong. */
    status: (text, tone) => {
      said.textContent = text;
      said.className = `textbox-status${tone ? ` is-${tone}` : ""}`;
      if (text) input.setAttribute("aria-describedby", said.id);
      else input.removeAttribute("aria-describedby");
    },
    /** Lists the completions again, for when what `complete` knows has changed. */
    refresh: () => {
      if (menuShut || document.activeElement !== input) return;
      menu = completing();
      draw();
    },
  };
}
