// Records what the user right-clicked and, when the "Leave feedback for agent"
// menu item fires, shows a note panel. Saving goes through the service worker
// to the native host; a failed save keeps the draft open.

(() => {
  "use strict";

  const clip = (value, max) => {
    const text = (value ?? "").replace(/\s+/g, " ").trim();
    if (!text) return undefined;
    return text.length > max ? `${text.slice(0, max - 1)}…` : text;
  };

  const segment = (el) => {
    const tag = el.tagName.toLowerCase();
    if (el.id) return `${tag}#${CSS.escape(el.id)}`;
    const classes = [...el.classList].slice(0, 2).map((c) => `.${CSS.escape(c)}`).join("");
    const siblings = el.parentElement
      ? [...el.parentElement.children].filter((c) => c.tagName === el.tagName)
      : [];
    return siblings.length > 1
      ? `${tag}${classes}:nth-of-type(${siblings.indexOf(el) + 1})`
      : `${tag}${classes}`;
  };

  const selector = (el) => {
    const parts = [];
    for (let cur = el; cur && cur !== document.documentElement && parts.length < 8; cur = cur.parentElement) {
      parts.unshift(segment(cur));
      if (cur.id) break;
    }
    return parts.join(" > ");
  };

  const describe = (el) => {
    const r = el.getBoundingClientRect();
    return {
      selector: selector(el),
      tag: el.tagName.toLowerCase(),
      classes: [...el.classList],
      attributes: Object.fromEntries(
        [...el.attributes]
          .filter((a) => a.name !== "class" && a.name !== "style")
          .map((a) => [a.name, clip(a.value, 200) ?? ""]),
      ),
      text: clip(el.innerText ?? el.textContent, 300),
      outer_html: clip(el.outerHTML, 1500),
      rect: { x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height) },
    };
  };

  const browserContext = () => ({
    user_agent: navigator.userAgent,
    platform: navigator.userAgentData?.platform ?? navigator.platform,
    language: navigator.language,
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    viewport: { width: innerWidth, height: innerHeight },
    screen: { width: screen.width, height: screen.height },
    device_pixel_ratio: devicePixelRatio,
    scroll: { x: Math.round(scrollX), y: Math.round(scrollY) },
    color_scheme: matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light",
  });

  // crypto.randomUUID needs a secure context; plain-http pages still get notes.
  const noteId = () =>
    [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");

  // --- UI: a closed shadow root keeps page CSS and script out. Handlers ignore
  // synthetic events because notes are pasted into a coding agent, so page
  // script must not be able to open the panel or save. ---
  const host = document.createElement("div");
  host.setAttribute("data-agent-feedback", "");
  const root = host.attachShadow({ mode: "closed" });
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    :host { all: initial; }
    * { box-sizing: border-box; font: 13px/1.4 system-ui, sans-serif; }
    .panel, .toast { position: fixed; z-index: 2147483647; background: #1e1e1e; color: #eee;
      border: 1px solid #555; border-radius: 8px; box-shadow: 0 6px 24px #0007; }
    .panel { width: 340px; padding: 10px; display: none; }
    .panel.open { display: block; }
    .target { color: #aaa; font-family: ui-monospace, monospace; font-size: 11px; margin: 0 0 6px;
      overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    textarea { width: 100%; min-height: 90px; resize: vertical; background: #111; color: #eee;
      border: 1px solid #555; border-radius: 6px; padding: 6px; }
    .row { display: flex; gap: 6px; justify-content: flex-end; align-items: center; margin-top: 6px; }
    .hint { color: #888; font-size: 11px; margin-right: auto; }
    .error { color: #f88; font-size: 11px; margin-top: 6px; }
    .error:empty { display: none; }
    button { background: #333; color: #eee; border: 1px solid #666; border-radius: 6px; padding: 4px 10px; cursor: pointer; }
    button.primary { background: #2f6fde; border-color: #2f6fde; }
    button:disabled { opacity: 0.6; cursor: default; }
    .toast { right: 12px; bottom: 12px; padding: 6px 10px; color: #9c9; display: none; }
    .toast.show { display: block; }
  `);
  const el = (tag, className, ...children) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    node.append(...children);
    return node;
  };
  const target = el("p", "target");
  const textarea = el("textarea");
  textarea.placeholder = "What should change here?";
  const error = el("div", "error");
  const cancelButton = el("button", "cancel", "Cancel");
  const saveButton = el("button", "primary", "Save");
  const panel = el(
    "div",
    "panel",
    target,
    textarea,
    error,
    el("div", "row", el("span", "hint", "Enter saves · Shift+Enter newline · Esc cancels"), cancelButton, saveButton),
  );
  const toast = el("div", "toast");
  root.adoptedStyleSheets = [sheet];
  root.append(panel, toast);

  // Snapshot of the last trusted right-click, taken before the menu opens so
  // the selection and scroll position are what the user saw.
  let lastClick = null;
  // The note being written; its id is fixed so a retried save is idempotent.
  let pending = null;
  let saving = false;
  let toastTimer;

  const flash = (message) => {
    toast.textContent = message;
    toast.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toast.classList.remove("show"), 2500);
  };

  const close = () => {
    panel.classList.remove("open");
    pending = null;
    textarea.value = "";
    error.textContent = "";
  };

  const open = () => {
    if (!lastClick) return;
    if (!host.isConnected) document.documentElement.append(host);
    const { x, y, ...context } = lastClick;
    pending = { id: noteId(), ...context };
    error.textContent = "";
    target.textContent = pending.element.selector;
    target.title = pending.element.selector;
    panel.classList.add("open");
    panel.style.left = `${Math.max(8, Math.min(x + 12, innerWidth - 348))}px`;
    panel.style.top = `${Math.max(8, Math.min(y + 12, innerHeight - panel.offsetHeight - 8))}px`;
    textarea.focus({ preventScroll: true });
  };

  const submit = async () => {
    const feedback = textarea.value.trim();
    if (!feedback || !pending || saving) return;
    saving = true;
    saveButton.disabled = true;
    try {
      const reply = await chrome.runtime.sendMessage({
        type: "save",
        note: { ...pending, feedback, created_at: new Date().toISOString() },
      });
      if (!reply?.ok) throw new Error(reply?.error ?? "no reply from extension");
      close();
      flash(`saved · ${reply.pending} pending for this site`);
    } catch (err) {
      error.textContent = `Not saved: ${err.message}`;
    } finally {
      saving = false;
      saveButton.disabled = false;
    }
  };

  const trusted = (fn) => (e) => {
    if (e.isTrusted) return fn(e);
  };

  saveButton.addEventListener("click", trusted(submit));
  cancelButton.addEventListener("click", trusted(close));

  // Keys typed in the panel must not reach page hotkey handlers, which see the
  // retargeted shadow host rather than our textarea.
  for (const type of ["keydown", "keyup", "keypress"]) {
    panel.addEventListener(type, (e) => e.stopPropagation());
  }
  textarea.addEventListener(
    "keydown",
    trusted((e) => {
      if (e.key === "Escape") close();
      else if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        submit();
      }
    }),
  );

  document.addEventListener(
    "contextmenu",
    (e) => {
      if (!e.isTrusted) return;
      const path = e.composedPath();
      if (path.includes(host)) return;
      const element = path.find((n) => n instanceof Element);
      if (!element) return;
      lastClick = {
        x: e.clientX,
        y: e.clientY,
        url: location.href,
        title: document.title,
        referrer: document.referrer || undefined,
        selection: clip(getSelection()?.toString(), 1000),
        click: { x: Math.round(e.clientX), y: Math.round(e.clientY), page_x: Math.round(e.pageX), page_y: Math.round(e.pageY) },
        element: describe(element),
        browser: browserContext(),
      };
    },
    { capture: true, passive: true },
  );

  chrome.runtime.onMessage.addListener((message) => {
    if (message?.type === "open") open();
  });
})();
