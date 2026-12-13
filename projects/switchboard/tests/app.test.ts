import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

type Handler = (event: FakeEvent) => void;

class FakeEvent {
  type: string;
  target: FakeNode | null = null;
  currentTarget: FakeNode | null = null;
  relatedTarget: FakeNode | null = null;
  bubbles: boolean;
  cancelable: boolean;
  defaultPrevented = false;
  propagationStopped = false;
  key = "";
  shiftKey = false;
  ctrlKey = false;
  altKey = false;
  metaKey = false;
  isComposing = false;

  constructor(type: string, init: Record<string, unknown> = {}) {
    this.type = type;
    this.bubbles = init.bubbles !== undefined ? Boolean(init.bubbles) : true;
    this.cancelable = init.cancelable !== undefined ? Boolean(init.cancelable) : true;
    Object.assign(this, init);
  }

  preventDefault(): void {
    if (this.cancelable) this.defaultPrevented = true;
  }

  stopPropagation(): void {
    this.propagationStopped = true;
  }
}

function camelToDataAttr(prop: string): string {
  return `data-${prop.replace(/[A-Z]/g, (m) => `-${m.toLowerCase()}`)}`;
}

function splitTopLevel(selector: string, sep: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let quote = "";
  let start = 0;
  for (let i = 0; i < selector.length; i += 1) {
    const ch = selector[i];
    if (quote) {
      if (ch === quote) quote = "";
      continue;
    }
    if (ch === '"' || ch === "'") quote = ch;
    else if (ch === "[" || ch === "(") depth += 1;
    else if (ch === "]" || ch === ")") depth = Math.max(0, depth - 1);
    else if (depth === 0 && ch === sep) {
      out.push(selector.slice(start, i).trim());
      start = i + 1;
    }
  }
  out.push(selector.slice(start).trim());
  return out.filter(Boolean);
}

function matchesSimple(el: FakeElement, simple: string): boolean {
  let rest = simple.trim();
  if (!rest || rest === "*") return true;
  const tagMatch = /^[A-Za-z0-9_-]+/.exec(rest);
  if (tagMatch) {
    if (el.localName !== tagMatch[0].toLowerCase()) return false;
    rest = rest.slice(tagMatch[0].length);
  }
  while (rest.length > 0) {
    if (rest.startsWith("#")) {
      const m = /^#([A-Za-z0-9_-]+)/.exec(rest)!;
      if (el.id !== m[1]) return false;
      rest = rest.slice(m[0].length);
    } else if (rest.startsWith(".")) {
      const m = /^\.([A-Za-z0-9_-]+)/.exec(rest)!;
      if (!el.classList.contains(m[1])) return false;
      rest = rest.slice(m[0].length);
    } else if (rest.startsWith("[")) {
      const end = rest.indexOf("]");
      const inner = rest.slice(1, end);
      const eq = inner.indexOf("=");
      if (eq === -1) {
        if (!el.hasAttribute(inner.trim())) return false;
      } else {
        const attr = inner.slice(0, eq).trim();
        const rawVal = inner.slice(eq + 1).trim();
        const want = rawVal.replace(/^["']|["']$/g, "");
        if (el.getAttribute(attr) !== want) return false;
      }
      rest = rest.slice(end + 1);
    } else if (rest.startsWith(":not(")) {
      let depth = 0;
      let end = 4;
      while (end < rest.length) {
        if (rest[end] === "(") depth += 1;
        else if (rest[end] === ")") {
          depth -= 1;
          if (depth === 0) break;
        }
        end += 1;
      }
      const inner = rest.slice(5, end);
      if (matchesSimple(el, inner)) return false;
      rest = rest.slice(end + 1);
    } else {
      return false;
    }
  }
  return true;
}

function matchesSelector(el: FakeElement, selector: string, scopeRoot?: FakeElement): boolean {
  for (const part of splitTopLevel(selector, ",")) {
    let s = part;
    let scoped = false;
    if (s.startsWith(":scope")) {
      scoped = true;
      s = s.slice(":scope".length).trim();
    }
    if (scoped && s.startsWith(">")) {
      const rhs = s.slice(1).trim();
      if (el.parentElement === scopeRoot && matchesSimple(el, rhs)) return true;
      continue;
    }
    const tokens = s.replace(/\s*>\s*/g, " > ").split(/\s+/).filter(Boolean);
    const matchChain = (node: FakeElement | null, idx: number): boolean => {
      if (!node || idx < 0) return false;
      const tok = tokens[idx];
      if (!matchesSimple(node, tok)) return false;
      if (idx === 0) return true;
      if (tokens[idx - 1] === ">") {
        return matchChain(node.parentElement, idx - 2);
      }
      let cur = node.parentElement;
      while (cur) {
        if (matchChain(cur, idx - 1)) return true;
        cur = cur.parentElement;
      }
      return false;
    };
    if (matchChain(el, tokens.length - 1)) return true;
  }
  return false;
}

class FakeNode {
  ownerDocument: FakeDocument;
  parentNode: FakeElement | null = null;
  childNodes: FakeNode[] = [];
  private listeners = new Map<string, Handler[]>();

  constructor(doc: FakeDocument) {
    this.ownerDocument = doc;
  }

  get parentElement(): FakeElement | null {
    return this.parentNode;
  }

  get isConnected(): boolean {
    let cur: FakeNode | null = this;
    while (cur) {
      if (cur === this.ownerDocument.documentElement || cur === this.ownerDocument.body) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  addEventListener(type: string, fn: Handler): void {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }

  removeEventListener(type: string, fn: Handler): void {
    const list = this.listeners.get(type);
    if (!list) return;
    const idx = list.indexOf(fn);
    if (idx !== -1) list.splice(idx, 1);
  }

  dispatchEvent(event: FakeEvent): boolean {
    if (!event.target) event.target = this;
    const path: FakeNode[] = [];
    let cur: FakeNode | null = this;
    while (cur) {
      path.push(cur);
      cur = cur.parentNode;
    }
    if (this !== (this.ownerDocument as unknown as FakeNode)) {
      path.push(this.ownerDocument as unknown as FakeNode);
    }
    for (const node of path) {
      if (event.propagationStopped) break;
      event.currentTarget = node;
      const onProp = (node as unknown as Record<string, unknown>)[`on${event.type}`];
      if (typeof onProp === "function") (onProp as Handler).call(node, event);
      for (const fn of [...(node.listeners.get(event.type) ?? [])]) {
        fn.call(node, event);
      }
      if (!event.bubbles) break;
    }
    return !event.defaultPrevented;
  }
}

class FakeText extends FakeNode {
  data: string;
  constructor(doc: FakeDocument, data: string) {
    super(doc);
    this.data = data;
  }
  get textContent(): string {
    return this.data;
  }
  set textContent(val: string) {
    this.data = String(val ?? "");
  }
}

class FakeElement extends FakeNode {
  localName: string;
  tagName: string;
  namespaceURI: string;
  private attrs = new Map<string, string>();
  private _value = "";
  private _checked = false;
  selectionStart = 0;
  selectionEnd = 0;
  scrollTop = 0;
  scrollLeft = 0;
  scrollHeight = 400;
  clientHeight = 200;
  scrollWidth = 0;
  clientWidth = 0;
  rows = 1;
  spellcheck = false;
  autocapitalize = "";
  wrap = "";
  maxLength = -1;
  scrolledBy: Array<{ top: number }> = [];
  scrolledTo: Array<{ top: number }> = [];
  scrolledIntoView = 0;
  style: Record<string, string> = {};
  lastFocusOptions: { preventScroll?: boolean } | undefined = undefined;
  onclick: Handler | null = null;
  onsubmit: Handler | null = null;
  dataset: Record<string, string>;

  constructor(doc: FakeDocument, tag: string, ns = "http://www.w3.org/1999/xhtml") {
    super(doc);
    this.namespaceURI = ns;
    this.localName = tag.toLowerCase();
    this.tagName = ns === "http://www.w3.org/2000/svg" ? tag : tag.toUpperCase();
    this.dataset = new Proxy(
      {},
      {
        get: (_t, prop) => {
          if (typeof prop !== "string") return undefined;
          return this.attrs.get(camelToDataAttr(prop));
        },
        set: (_t, prop, value) => {
          if (typeof prop !== "string") return true;
          this.attrs.set(camelToDataAttr(prop), String(value));
          return true;
        },
        deleteProperty: (_t, prop) => {
          if (typeof prop !== "string") return true;
          this.attrs.delete(camelToDataAttr(prop));
          return true;
        },
        has: (_t, prop) => typeof prop === "string" && this.attrs.has(camelToDataAttr(prop)),
      },
    );
  }

  get id(): string {
    return this.attrs.get("id") ?? "";
  }
  set id(v: string) {
    this.attrs.set("id", String(v));
  }

  get className(): string {
    return this.attrs.get("class") ?? "";
  }
  set className(v: string) {
    this.attrs.set("class", String(v));
  }

  get classList() {
    const read = () => this.className.split(/\s+/).filter(Boolean);
    const write = (list: string[]) => {
      this.className = list.join(" ");
    };
    return {
      contains: (c: string) => read().includes(c),
      add: (...cs: string[]) => {
        const cur = read();
        for (const c of cs) if (c && !cur.includes(c)) cur.push(c);
        write(cur);
      },
      remove: (...cs: string[]) => write(read().filter((c) => !cs.includes(c))),
      toggle: (c: string, force?: boolean) => {
        const cur = read();
        const has = cur.includes(c);
        const want = force === undefined ? !has : Boolean(force);
        if (want && !has) cur.push(c);
        else if (!want && has) cur.splice(cur.indexOf(c), 1);
        write(cur);
        return want;
      },
    };
  }

  get hidden(): boolean {
    return this.attrs.has("hidden");
  }
  set hidden(v: boolean) {
    if (v) this.attrs.set("hidden", "");
    else this.attrs.delete("hidden");
  }

  get disabled(): boolean {
    return this.attrs.has("disabled");
  }
  set disabled(v: boolean) {
    if (v) this.attrs.set("disabled", "");
    else this.attrs.delete("disabled");
  }

  get readOnly(): boolean {
    return this.attrs.has("readonly");
  }
  set readOnly(v: boolean) {
    if (v) this.attrs.set("readonly", "");
    else this.attrs.delete("readonly");
  }

  get placeholder(): string {
    return this.attrs.get("placeholder") ?? "";
  }
  set placeholder(v: string) {
    this.attrs.set("placeholder", String(v));
  }

  get checked(): boolean {
    return this._checked;
  }
  set checked(v: boolean) {
    this._checked = Boolean(v);
  }

  get value(): string {
    if (this.localName === "select") {
      const opts = this.querySelectorAll("option");
      if (this._value && opts.some((o) => o.value === this._value)) return this._value;
      const sel = opts.find((o) => o.hasAttribute("selected")) ?? opts[0];
      return sel ? sel.value : this._value;
    }
    if (this.localName === "option") {
      return this.attrs.get("value") ?? this.textContent;
    }
    return this._value;
  }
  set value(v: string) {
    this._value = String(v ?? "");
    if (this.localName === "textarea" || this.localName === "input") {
      this.selectionStart = this._value.length;
      this.selectionEnd = this._value.length;
    }
  }

  get children(): FakeElement[] {
    return this.childNodes.filter((n): n is FakeElement => n instanceof FakeElement);
  }
  get childElementCount(): number {
    return this.children.length;
  }
  get firstElementChild(): FakeElement | null {
    return this.children[0] ?? null;
  }
  get lastElementChild(): FakeElement | null {
    const ch = this.children;
    return ch[ch.length - 1] ?? null;
  }

  get textContent(): string {
    return this.childNodes.map((n) => (n instanceof FakeText ? n.data : (n as FakeElement).textContent)).join("");
  }
  set textContent(v: string) {
    this.replaceChildren();
    const s = String(v ?? "");
    if (s) this.append(s);
  }

  setAttribute(name: string, val: string): void {
    const key = name.toLowerCase();
    this.attrs.set(key, String(val));
    if (key === "value") this._value = String(val);
    if (key === "checked") this._checked = true;
  }
  getAttribute(name: string): string | null {
    const key = name.toLowerCase();
    return this.attrs.has(key) ? this.attrs.get(key)! : null;
  }
  hasAttribute(name: string): boolean {
    return this.attrs.has(name.toLowerCase());
  }
  removeAttribute(name: string): void {
    this.attrs.delete(name.toLowerCase());
  }

  private detachFromParent(node: FakeNode): void {
    if (node.parentNode) {
      const idx = node.parentNode.childNodes.indexOf(node);
      if (idx !== -1) node.parentNode.childNodes.splice(idx, 1);
      node.parentNode = null;
    }
  }

  private fixFocusAfterRemoval(): void {
    // Match real browser behavior: detaching the focused element drops activeElement
    // back to document.body WITHOUT dispatching a blur event.
    const active = this.ownerDocument.activeElement;
    if (active && active !== this.ownerDocument.body && !active.isConnected) {
      this.ownerDocument.activeElement = this.ownerDocument.body;
    }
  }

  append(...items: Array<FakeNode | string | number>): void {
    for (const item of items) {
      const node =
        item instanceof FakeNode ? item : new FakeText(this.ownerDocument, String(item));
      this.detachFromParent(node);
      node.parentNode = this;
      this.childNodes.push(node);
    }
  }

  prepend(...items: Array<FakeNode | string | number>): void {
    const nodes = items.map((item) => {
      const node =
        item instanceof FakeNode ? item : new FakeText(this.ownerDocument, String(item));
      this.detachFromParent(node);
      node.parentNode = this;
      return node;
    });
    this.childNodes.unshift(...nodes);
  }

  insertBefore(node: FakeNode, ref: FakeNode | null): FakeNode {
    this.detachFromParent(node);
    node.parentNode = this;
    if (!ref) {
      this.childNodes.push(node);
    } else {
      const idx = this.childNodes.indexOf(ref);
      if (idx === -1) this.childNodes.push(node);
      else this.childNodes.splice(idx, 0, node);
    }
    return node;
  }

  replaceChildren(...items: Array<FakeNode | string | number>): void {
    for (const child of this.childNodes) child.parentNode = null;
    this.childNodes = [];
    this.append(...items);
    this.fixFocusAfterRemoval();
  }

  remove(): void {
    this.detachFromParent(this);
    this.fixFocusAfterRemoval();
  }

  contains(other: FakeNode | null): boolean {
    let cur = other;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  matches(selector: string): boolean {
    return matchesSelector(this, selector);
  }

  closest(selector: string): FakeElement | null {
    let cur: FakeElement | null = this;
    while (cur) {
      if (matchesSelector(cur, selector)) return cur;
      cur = cur.parentElement;
    }
    return null;
  }

  querySelectorAll(selector: string): FakeElement[] {
    const out: FakeElement[] = [];
    const walk = (node: FakeElement) => {
      for (const child of node.children) {
        if (matchesSelector(child, selector, this)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }

  querySelector(selector: string): FakeElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }

  focus(options?: { preventScroll?: boolean }): void {
    if (this.disabled) return;
    this.lastFocusOptions = options;
    if (!options?.preventScroll) {
      let ancestor = this.parentElement;
      while (ancestor) {
        if (ancestor.scrollHeight > ancestor.clientHeight) {
          ancestor.scrollTop = ancestor.scrollHeight - ancestor.clientHeight;
        }
        ancestor = ancestor.parentElement;
      }
    }
    const prev = this.ownerDocument.activeElement;
    if (prev === this) return;
    this.ownerDocument.activeElement = this;
    if (prev && prev !== this.ownerDocument.body) {
      prev.dispatchEvent(new FakeEvent("blur", { bubbles: false }));
    }
    this.dispatchEvent(new FakeEvent("focus", { bubbles: false }));
    this.dispatchEvent(new FakeEvent("focusin", { bubbles: true }));
  }

  blur(): void {
    if (this.ownerDocument.activeElement !== this) return;
    this.ownerDocument.activeElement = this.ownerDocument.body;
    this.dispatchEvent(new FakeEvent("blur", { bubbles: false }));
  }

  select(): void {
    this.selectionStart = 0;
    this.selectionEnd = this._value.length;
  }

  setSelectionRange(start: number, end: number): void {
    this.selectionStart = start;
    this.selectionEnd = end;
  }

  scrollBy(opts: { top?: number }): void {
    this.scrollTop += opts.top ?? 0;
    this.scrolledBy.push({ top: opts.top ?? 0 });
  }

  scrollTo(opts: { top?: number }): void {
    this.scrollTop = opts.top ?? 0;
    this.scrolledTo.push({ top: opts.top ?? 0 });
  }

  scrollIntoView(): void {
    this.scrolledIntoView += 1;
  }

  getBoundingClientRect() {
    return { top: 0, bottom: 50, left: 0, right: 200, width: 200, height: 50 };
  }

  click(): void {
    this.dispatchEvent(new FakeEvent("click", { bubbles: true, cancelable: true }));
  }

  requestSubmit(): void {
    this.dispatchEvent(new FakeEvent("submit", { bubbles: true, cancelable: true }));
  }
}

class FakeDocument extends FakeNode {
  documentElement: FakeElement;
  body: FakeElement;
  activeElement: FakeElement;

  constructor() {
    super(null as unknown as FakeDocument);
    this.ownerDocument = this;
    this.documentElement = new FakeElement(this, "html");
    this.body = new FakeElement(this, "body");
    this.documentElement.append(this.body);
    this.activeElement = this.body;
  }

  createElement(tag: string): FakeElement {
    return new FakeElement(this, tag);
  }

  createElementNS(ns: string, tag: string): FakeElement {
    return new FakeElement(this, tag, ns);
  }

  createTextNode(data: string): FakeText {
    return new FakeText(this, String(data));
  }

  getElementById(id: string): FakeElement | null {
    return this.body.querySelector(`#${id}`);
  }

  querySelector(selector: string): FakeElement | null {
    return this.body.querySelector(selector);
  }

  querySelectorAll(selector: string): FakeElement[] {
    return this.body.querySelectorAll(selector);
  }

  importNode(node: FakeElement): FakeElement {
    return node;
  }
}

function buildIndexDom(doc: FakeDocument): void {
  const mk = (tag: string, attrs: Record<string, string | boolean> = {}, ...children: Array<FakeElement | string>) => {
    const node = doc.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v === false) continue;
      if (v === true) node.setAttribute(k, "");
      else node.setAttribute(k, v);
    }
    node.append(...children);
    return node;
  };
  const topbar = mk(
    "header",
    { id: "topbar" },
    mk(
      "div",
      { class: "brand-group" },
      mk("h1", {}, mk("button", { type: "button", id: "btn-home", class: "brand-btn" }, "switchboard")),
      mk("span", { id: "mode-pill", class: "mode-pill mode-normal" }, "NORMAL"),
      mk("span", { id: "mark-pill", class: "mark-pill", hidden: true }),
    ),
    mk("p", { id: "status", role: "status" }, "Loading…"),
    mk(
      "div",
      { class: "toolbar", role: "toolbar" },
      mk("button", { type: "button", id: "btn-view-workspace", class: "tool-btn", "aria-pressed": "true" }, "Workspace"),
      mk("button", { type: "button", id: "btn-view-topology", class: "tool-btn", "aria-pressed": "false" }, "Graph"),
      mk("button", { type: "button", id: "btn-view-journal", class: "tool-btn", "aria-pressed": "false" }, "Journal"),
      mk("button", { type: "button", id: "btn-picker", class: "tool-btn" }, "Jump"),
      mk("button", { type: "button", id: "btn-spawn", class: "tool-btn" }, "+ Session"),
      mk("button", { type: "button", id: "btn-help", class: "tool-btn" }, "?"),
    ),
  );
  const rail = mk(
    "nav",
    { id: "rail" },
    mk(
      "div",
      { id: "rail-modes", role: "tablist" },
      ...["inbox", "sessions", "prs", "reviews", "objects", "watches"].map((m) =>
        mk(
          "button",
          {
            type: "button",
            class: `rail-mode-btn${m === "sessions" ? " is-active" : ""}`,
            "data-rail-mode": m,
            role: "tab",
            "aria-selected": String(m === "sessions"),
            hidden: m === "watches",
          },
          mk("span", { class: "mode-label" }, m),
          mk("span", { id: `count-${m}`, class: "mode-count" }, "0"),
        ),
      ),
    ),
    mk("div", { id: "rail-subbar", hidden: true }),
    mk("div", { id: "rail-filter-bar" }),
    mk("div", { id: "rail-list", tabindex: "0", role: "listbox" }),
  );
  const stage = mk(
    "section",
    { id: "stage" },
    mk("div", { id: "slots" }, mk("article", { id: "slot-0", class: "slot is-focused", "data-slot": "0" })),
    mk("div", { id: "journal-view", hidden: true }),
    mk(
      "div",
      { id: "topology-view", hidden: true },
      mk(
        "div",
        { class: "topology-bar" },
        mk(
          "div",
          { class: "seg-group", role: "group" },
          mk("button", { type: "button", id: "btn-graph-focus", class: "btn", "aria-pressed": "true" }, "Focused"),
          mk("button", { type: "button", id: "btn-graph-global", class: "btn", "aria-pressed": "false" }, "Global Map"),
        ),
        mk(
          "div",
          { id: "global-graph-controls", class: "topology-controls", hidden: true },
          mk("select", { id: "cluster-mode" }, mk("option", { value: "workstream", selected: true }, "workstreams")),
          mk("select", { id: "strength" }, mk("option", { value: "viewed", selected: true }, "+ looked at")),
          mk("select", { id: "folder" }, mk("option", { value: "" }, "all")),
        ),
      ),
      mk("div", { id: "graph" }),
    ),
  );
  doc.body.append(
    topbar,
    mk("div", { id: "notice", hidden: true }),
    mk(
      "main",
      { id: "home", hidden: true },
      mk(
        "div",
        { class: "home-column" },
        mk(
          "div",
          { class: "home-top" },
          mk("span", { id: "home-status" }),
          mk("button", { type: "button", id: "btn-home-workspace", class: "home-link" }, "Workspace"),
        ),
        mk(
          "div",
          { id: "home-finder", class: "home-finder" },
          mk("div", { class: "home-query" }, mk("span", { id: "home-scopes" }), mk("div", { id: "home-box" })),
          mk(
            "div",
            { id: "home-hits", role: "listbox" },
            mk("div", { id: "home-card", class: "home-card", role: "option", hidden: true }),
            mk("ul", { id: "home-results", class: "home-results", hidden: true }),
          ),
        ),
        mk("nav", { id: "home-categories" }),
        mk("div", { id: "home-foot" }),
      ),
    ),
    mk("main", { id: "layout" }, rail, stage),
    mk("aside", { id: "hover-card", role: "dialog", hidden: true }),
    mk("aside", { id: "which-key", role: "dialog", hidden: true }),
    mk(
      "div",
      { id: "picker-backdrop", class: "modal-backdrop", hidden: true },
      mk(
        "div",
        { id: "picker-modal", role: "dialog", "aria-modal": "true" },
        mk("div", { class: "picker-head" }, mk("span", { class: "picker-badge" }, "JUMP"), mk("div", { id: "picker-box", class: "grow" })),
        mk("ul", { id: "picker-results", role: "listbox" }),
      ),
    ),
    mk(
      "div",
      { id: "sheet-backdrop", class: "modal-backdrop", hidden: true },
      mk("div", { id: "sheet-modal", role: "dialog", "aria-modal": "true", "aria-labelledby": "sheet-title" }),
    ),
  );
}

class FakeEventSource {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 2;
  url: string;
  readyState = FakeEventSource.CONNECTING;
  onopen: ((ev: unknown) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  private listeners = new Map<string, Array<(ev: { data: string }) => void>>();

  constructor(url: string) {
    this.url = url;
  }

  addEventListener(type: string, fn: (ev: { data: string }) => void): void {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }

  emit(type: string, data = ""): void {
    if (type === "open") {
      this.readyState = FakeEventSource.OPEN;
      this.onopen?.({});
    } else if (type === "error") {
      this.onerror?.({});
    }
    for (const fn of this.listeners.get(type) ?? []) fn({ data });
  }

  close(): void {
    this.readyState = FakeEventSource.CLOSED;
  }
}

export function sampleGraph(overrides: Record<string, unknown> = {}) {
  return {
    version: 1,
    generatedAt: 1_700_000_000_000,
    leaseError: null,
    historyCount: 2,
    historyDays: 7,
    reviewSeq: 1,
    projects: [],
    initiatives: [],
    workstreams: [
      {
        id: "ws-1",
        name: "WAL Core",
        status: "active",
        durable: true,
        inferred: false,
        sessions: ["s1"],
        objects: ["pr-1"],
        overlaps: 3,
      },
    ],
    overlaps: [],
    pendingPermissions: [],
    inbox: [],
    alerts: [] as unknown[],
    worktrees: [
      {
        id: "wt-1",
        folder: "~/src/turso",
        path: "/u/src/turso",
        branch: "feat/wal",
        headOid: "abc1234",
        ahead: 1,
        behind: 0,
        dirtyCount: 1,
        modifiedFiles: ["src/lib.rs"],
        sessions: ["s1"],
      },
    ],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [],
    sessions: [
      {
        id: "s1",
        harness: "omp",
        controlMode: "bridgeAttached",
        cwd: "/u/src/turso",
        folder: "~/src/turso",
        repository: "acme/turso",
        branch: "feat/wal",
        worktree: {
          id: "wt-1",
          folder: "~/src/turso",
          path: "/u/src/turso",
          branch: "feat/wal",
          headOid: "abc1234",
          ahead: 1,
          behind: 0,
          dirtyCount: 1,
          modifiedFiles: ["src/lib.rs"],
        },
        title: "Primary session",
        activity: "idle",
        liveness: "live",
        modified: 1_700_000_000_000,
        unread: false,
        objects: [{ object: "pr-1", kind: "branch", main: true, count: 1, anchors: [], anchorDetails: [] }],
        related: [],
      },
      {
        id: "s2",
        harness: "claude",
        controlMode: "resumableViaAcp",
        cwd: "/u/src/other",
        folder: "~/src/other",
        repository: "acme/other",
        branch: "main",
        title: "Secondary session",
        activity: "idle",
        liveness: "live",
        modified: 1_700_000_000_000,
        unread: false,
        objects: [],
        related: [],
      },
    ],
    objects: [
      {
        id: "pr-1",
        kind: "pullRequest",
        label: "#42 Fix WAL race",
        url: "https://github.com/acme/turso/pull/42",
        repository: "acme/turso",
        state: "open",
        ciState: "failure",
        reviewDecision: "changesRequested",
        unresolvedThreads: 1,
        authored: true,
        reviewRequested: false,
        inferred: false,
        headBranch: "feat/wal",
        baseBranch: "main",
      },
    ],
    edges: [
      { from: "session:s1", to: "object:pr-1", kind: "branch", main: true, weight: 8, manual: false },
      { from: "session:s1", to: "worktree:wt-1", kind: "runsIn", main: true, weight: 5, manual: false },
    ],
    ...overrides,
  };
}

interface FetchCall {
  url: string;
  init?: Record<string, unknown>;
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
}

async function bootApp(options: {
  /** The page's location hash; the first session's, so the page opens on the workspace, unless given. "" opens home. */
  hash?: string;
  fetchImpl?: (url: string, init?: Record<string, unknown>) => Promise<{ ok: boolean; status: number; json?: () => Promise<unknown>; text?: () => Promise<string> }>;
  /** More globals for the page, such as `Notification` or `navigator`. */
  extra?: Record<string, unknown>;
} = {}) {
  const doc = new FakeDocument();
  buildIndexDom(doc);
  const eventSources: FakeEventSource[] = [];
  const fetchCalls: FetchCall[] = [];
  const timers = new Map<number, { fn: () => void; ms: number; repeat: boolean }>();
  let nextTimerId = 1;
  const rafQueue: Array<{ id: number; fn: () => void }> = [];
  let nextRafId = 1;
  const hashListeners: Array<() => void> = [];
  const locationObj = { hash: options.hash ?? "#session=s1", pathname: "/" };

  const defaultGraph = sampleGraph();
  const fetchMock = async (url: string, init?: Record<string, unknown>) => {
    fetchCalls.push({ url, init });
    if (options.fetchImpl) return options.fetchImpl(url, init);
    if (url === "/api/config") {
      return {
        ok: true,
        status: 200,
        json: async () => ({ harnesses: [{ harness: "omp", program: "omp acp", missing: null }] }),
      };
    }
    if (url === "/api/graph") {
      return { ok: true, status: 200, json: async () => defaultGraph };
    }
    if (url.includes("/conversation")) {
      return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
    }
    if (url.startsWith("/api/objects/")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ...defaultGraph.objects[0],
          key: "acme/turso#42",
          title: "#42 Fix WAL race",
          sessions: [],
        }),
      };
    }
    if (url === "/api/actions") {
      return { ok: true, status: 200, json: async () => ({ ok: true }) };
    }
    return { ok: false, status: 404, json: async () => ({ error: "not found" }) };
  };

  let uuidSeq = 1;
  const ctx: Record<string, unknown> = {
    document: doc,
    window: undefined as unknown,
    location: locationObj,
    history: {
      replaceState: (_s: unknown, _t: string, url: string) => {
        if (url.startsWith("#")) locationObj.hash = url;
        else if (url === "/") locationObj.hash = "";
      },
    },
    addEventListener: (type: string, fn: () => void) => {
      if (type === "hashchange") hashListeners.push(fn);
    },
    fetch: fetchMock,
    EventSource: class extends FakeEventSource {
      constructor(url: string) {
        super(url);
        eventSources.push(this);
      }
    },
    URLSearchParams,
    AbortController,
    CSS: { escape: (s: string) => s.replace(/[^A-Za-z0-9_-]/g, "\\$&") },
    crypto: { randomUUID: () => `uuid-${uuidSeq++}` },
    DOMParser: class {
      parseFromString() {
        const svg = doc.createElementNS("http://www.w3.org/2000/svg", "svg");
        const node = doc.createElementNS("http://www.w3.org/2000/svg", "g");
        node.className = "node";
        node.dataset.session = "s2";
        svg.append(node);
        return { documentElement: svg, querySelector: () => null };
      }
    },
    setTimeout: (fn: () => void, ms = 0) => {
      const id = nextTimerId++;
      timers.set(id, { fn, ms, repeat: false });
      return id;
    },
    clearTimeout: (id: number) => {
      timers.delete(id);
    },
    setInterval: (fn: () => void, ms = 0) => {
      const id = nextTimerId++;
      timers.set(id, { fn, ms, repeat: true });
      return id;
    },
    clearInterval: (id: number) => {
      timers.delete(id);
    },
    requestAnimationFrame: (fn: () => void) => {
      const id = nextRafId++;
      rafQueue.push({ id, fn });
      return id;
    },
    cancelAnimationFrame: (id: number) => {
      const idx = rafQueue.findIndex((item) => item.id === id);
      if (idx !== -1) rafQueue.splice(idx, 1);
    },
    innerWidth: 1280,
    innerHeight: 800,
    console,
    ...options.extra,
  };
  ctx.window = ctx;
  const page = vm.createContext(ctx);
  for (const script of [
    "markdown.js",
    "review.js",
    "leverage.js",
    "entities.js",
    "finder.js",
    "graph.js",
    "journal.js",
    "textbox.js",
    "keys.js",
    "app.js",
  ]) {
    vm.runInContext(
      readFileSync(new URL(`../web/${script}`, import.meta.url), "utf8"),
      page,
      { filename: script },
    );
  }
  await flushMicrotasks();

  const runTimers = (maxMs = Infinity) => {
    for (const [id, entry] of [...timers.entries()]) {
      if (entry.ms <= maxMs) {
        if (!entry.repeat) timers.delete(id);
        entry.fn();
      }
    }
  };
  const runRaf = () => {
    const batch = rafQueue.splice(0, rafQueue.length);
    for (const item of batch) item.fn();
  };
  const fireKey = (target: FakeNode, key: string, opts: Record<string, unknown> = {}) => {
    const ev = new FakeEvent("keydown", { key, bubbles: true, cancelable: true, ...opts });
    target.dispatchEvent(ev);
    return ev;
  };
  const triggerHashChange = (hash: string) => {
    locationObj.hash = hash;
    for (const fn of hashListeners) fn();
  };
  const getState = () => vm.runInContext("state", page);

  return {
    doc,
    page,
    getState,
    eventSources,
    fetchCalls,
    timers,
    runTimers,
    runRaf,
    fireKey,
    triggerHashChange,
    flushMicrotasks,
  };
}

test("Tab and Enter/Space pass through on buttons and SVG graph nodes without rail hijack", async () => {
  const { doc, getState, fireKey } = await bootApp();
  const railList = doc.getElementById("rail-list")!;
  const helpBtn = doc.getElementById("btn-help")!;

  // On #rail-list pointing at a non-section session row, Tab does NOT get hijacked.
  railList.focus();
  const tabOnSession = fireKey(railList, "Tab");
  assert.equal(tabOnSession.defaultPrevented, false);

  // Move point to the Closed history section row: unshifted Tab toggles fold, Shift+Tab does not.
  const secKey = getState().railItems.find((it: { kind: string }) => it.kind === "section")?.key;
  assert.ok(secKey, "expected history section row");
  getState().pointKey = secKey;
  const shiftTabOnSection = fireKey(railList, "Tab", { shiftKey: true });
  assert.equal(shiftTabOnSection.defaultPrevented, false);
  const tabOnSection = fireKey(railList, "Tab");
  assert.equal(tabOnSection.defaultPrevented, true);

  // Focused toolbar button keeps Enter and Space native activation.
  helpBtn.focus();
  const enterOnBtn = fireKey(helpBtn, "Enter");
  assert.equal(enterOnBtn.defaultPrevented, false);
  const spaceOnBtn = fireKey(helpBtn, " ");
  assert.equal(spaceOnBtn.defaultPrevented, false);
  assert.equal(getState().mode, "normal");
});

test("SVG focus-graph node keyboard Enter pivots without bubbling to rail entity.open", async () => {
  const { doc, page, getState, fireKey, flushMicrotasks } = await bootApp();
  vm.runInContext('showSlotTab("details")', page);
  await flushMicrotasks();

  // Point rail at s2 while slot displays s1's Details tab.
  getState().pointKey = "live:s2";
  const prNode = doc.querySelector('.fg-node[data-entity="object:pr-1"]')!;
  assert.ok(prNode, "expected PR node in focus graph");
  prNode.focus();
  const enterEv = fireKey(prNode, "Enter");
  assert.equal(enterEv.defaultPrevented, true);
  assert.equal(enterEv.propagationStopped, true);
  assert.equal(getState().slot.target.type, "object");
  assert.equal(getState().slot.target.id, "pr-1");
  assert.equal(getState().mode, "normal");

  // Space on a focus-graph node must not bubble to open the SPC leader menu.
  vm.runInContext('showSlotTab("details"); openTarget({ type: "session", id: "s1", scope: "live" })', page);
  await flushMicrotasks();
  const prNode2 = doc.querySelector('.fg-node[data-entity="object:pr-1"]')!;
  prNode2.focus();
  const spaceEv = fireKey(prNode2, " ");
  assert.equal(spaceEv.defaultPrevented, true);
  assert.equal(spaceEv.propagationStopped, true);
  assert.equal(getState().mode, "normal");
  assert.equal(doc.getElementById("which-key")!.hidden, true);
});

test("an overlap's breadcrumb names its sessions, not their ids", async () => {
  const { page } = await bootApp();
  const label = vm.runInContext(
    `state.graph.overlaps = [{ id: "ov1", sessions: ["s1", "s2"], severity: "high", details: [] }];
     targetLabel({ type: "overlap", id: "ov1", scope: "live" })`,
    page,
  );
  assert.equal(label, "Primary session ↔ Secondary session");
});

test("modals trap Tab focus, label #sheet-title, cancel hover timer, and restore trigger focus", async () => {
  const { doc, page, getState, fireKey, runTimers } = await bootApp();
  const helpBtn = doc.getElementById("btn-help")!;
  helpBtn.focus();

  // Hover an entity to start the 240ms hover timer, then immediately open Help sheet.
  const railItem = doc.querySelector('#rail-list [data-entity]')!;
  railItem.dispatchEvent(new FakeEvent("mousemove", { bubbles: true, clientX: 10, clientY: 10 }));
  railItem.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  vm.runInContext("openHelpSheet()", page);
  runTimers(500);
  assert.equal(doc.getElementById("hover-card")!.hidden, true, "hover card must not appear over modal");

  const sheetModal = doc.getElementById("sheet-modal")!;
  assert.equal(doc.getElementById("sheet-title")?.tagName, "H3");
  assert.ok(sheetModal.contains(doc.activeElement), "initial focus must move inside #sheet-modal");

  // Pressing Tab inside sheet stays trapped within #sheet-modal.
  const tabEv = fireKey(doc.activeElement, "Tab");
  assert.equal(tabEv.defaultPrevented, true);
  assert.ok(sheetModal.contains(doc.activeElement), "Tab must stay trapped inside #sheet-modal");

  // Escape closes sheet and restores focus to trigger button.
  fireKey(doc.activeElement, "Escape");
  assert.equal(doc.getElementById("sheet-backdrop")!.hidden, true);
  assert.equal(doc.activeElement, helpBtn);

  // Picker modal also traps Tab, exposes ARIA options + activedescendant, and restores focus.
  vm.runInContext('openPicker("all")', page);
  const pickerList = doc.getElementById("picker-results")!;
  assert.equal(pickerList.getAttribute("aria-activedescendant"), "picker-opt-0");
  assert.equal(pickerList.firstElementChild?.getAttribute("role"), "option");
  assert.equal(pickerList.firstElementChild?.getAttribute("aria-selected"), "true");
  const pickerTab = fireKey(doc.activeElement, "Tab");
  assert.equal(pickerTab.defaultPrevented, true);
  assert.ok(doc.getElementById("picker-modal")!.contains(doc.activeElement));
  fireKey(doc.activeElement, "Escape");
  assert.equal(doc.activeElement, helpBtn);
  assert.equal(getState().mode, "normal");
});

test("Esc in a sheet's box first leaves edited text, then closes; the hint says which", async () => {
  const { doc, page, fireKey } = await bootApp();
  const backdrop = doc.getElementById("sheet-backdrop")!;
  vm.runInContext("openWatchSheet()", page);
  const box = doc.querySelector("#sheet-modal textarea")!;
  const hints = doc.querySelector("#sheet-modal .textbox-hints")!;
  box.focus();
  assert.match(hints.textContent, /Esc close/, "an untouched box closes the sheet");

  box.value = "when ci passes";
  box.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  assert.match(hints.textContent, /Esc leave/);
  fireKey(box, "Escape");
  assert.equal(backdrop.hidden, false, "the first Esc keeps the sheet and what was typed");
  assert.equal(box.value, "when ci passes");
  assert.notEqual(doc.activeElement, box, "the first Esc leaves the box");
  assert.match(hints.textContent, /Esc close/);

  fireKey(doc.activeElement, "Escape");
  assert.equal(backdrop.hidden, true, "the second Esc closes the sheet");

  // A box that holds only what it started with closes at once.
  vm.runInContext("openWatchSheet()", page);
  const fresh = doc.querySelector("#sheet-modal textarea")!;
  fresh.focus();
  fireKey(fresh, "Escape");
  assert.equal(backdrop.hidden, true);
});

test("a sheet closes from its backdrop only when the press starts there too", async () => {
  const { doc, page } = await bootApp();
  const backdrop = doc.getElementById("sheet-backdrop")!;
  vm.runInContext("openWatchSheet()", page);
  const box = doc.querySelector("#sheet-modal textarea")!;

  // Selecting text in the box and letting go over the backdrop.
  box.dispatchEvent(new FakeEvent("mousedown", { bubbles: true }));
  backdrop.dispatchEvent(new FakeEvent("mouseup", { bubbles: true }));
  backdrop.dispatchEvent(new FakeEvent("click", { bubbles: true }));
  assert.equal(backdrop.hidden, false, "a drag out of the sheet must not close it");

  backdrop.dispatchEvent(new FakeEvent("mousedown", { bubbles: true }));
  backdrop.dispatchEvent(new FakeEvent("click", { bubbles: true }));
  assert.equal(backdrop.hidden, true);
});

test("a failed conversation, object or global map load says so and retries", async () => {
  const failing = new Set(["/conversation", "/api/objects/", "/graph.svg"]);
  const g = sampleGraph();
  const app = await bootApp({
    fetchImpl: async (url) => {
      for (const part of failing) {
        if (url.includes(part)) return { ok: false, status: 500, json: async () => ({}), text: async () => "" };
      }
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.startsWith("/api/objects/")) {
        return { ok: true, status: 200, json: async () => ({ ...g.objects[0], sessions: [] }) };
      }
      if (url.startsWith("/graph.svg")) return { ok: true, status: 200, text: async () => "<svg></svg>" };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  const retry = async (host: FakeElement, part: string) => {
    const failed = host.querySelector(".load-failed");
    assert.ok(failed, `a failed ${part} load must say so`);
    failing.delete(part);
    failed.querySelector("button")!.click();
    await app.flushMicrotasks();
    assert.equal(host.querySelector(".load-failed"), null, `Retry must load the ${part} again`);
  };

  const slot = app.doc.getElementById("slot-0")!;
  await retry(slot, "/conversation");
  assert.match(slot.textContent, /No messages in this transcript yet/);

  vm.runInContext('openTarget({ type: "object", id: "pr-1", scope: "live" })', app.page);
  await app.flushMicrotasks();
  await retry(slot, "/api/objects/");

  vm.runInContext('state.view = "topology"; state.graphMode = "global"; render()', app.page);
  await app.flushMicrotasks();
  const map = app.doc.getElementById("graph")!;
  await retry(map, "/graph.svg");
  assert.ok(map.querySelector("svg"));
});

test("rail exposes listbox ARIA attributes and ignores mouseover inside #hover-card", async () => {
  const { doc, page, runTimers } = await bootApp();
  const railList = doc.getElementById("rail-list")!;
  const firstOpt = railList.firstElementChild!;
  assert.equal(firstOpt.getAttribute("role"), "option");
  assert.equal(firstOpt.getAttribute("aria-selected"), "true");
  assert.equal(railList.getAttribute("aria-activedescendant"), firstOpt.id);

  const secHead = railList.querySelector(".rail-section-head")!;
  assert.equal(secHead.getAttribute("role"), "button");
  assert.equal(secHead.getAttribute("aria-expanded"), "false");

  // Show hover card for s1 (which contains an object chip with data-entity="object:pr-1").
  vm.runInContext('showHoverCard("session:s1", false)', page);
  const hoverCard = doc.getElementById("hover-card")!;
  const innerChip = hoverCard.querySelector('[data-entity="object:pr-1"]')!;
  assert.ok(innerChip, "expected inner entity chip in hover card");
  innerChip.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  runTimers(500);
  assert.equal(vm.runInContext("state.hoverUri", page), "session:s1");
});

test("opening the leader menu closes the hover card", async () => {
  const { doc, page, getState, fireKey } = await bootApp();
  vm.runInContext('showHoverCard("session:s1", true)', page);
  const hoverCard = doc.getElementById("hover-card")!;
  assert.equal(hoverCard.hidden, false);
  fireKey(doc.getElementById("rail-list")!, " ");
  assert.equal(getState().mode, "leader");
  assert.equal(hoverCard.hidden, true, "the which-key menu must not draw over a card left open");
});

test("the hover card stays open while the pointer crosses over to it", async () => {
  const { doc, page, runTimers } = await bootApp();
  const trigger = doc.querySelector("#rail-list [data-entity]")!;
  vm.runInContext(`showHoverCard(${JSON.stringify(trigger.dataset.entity)}, false)`, page);
  const hoverCard = doc.getElementById("hover-card")!;
  const inCard = hoverCard.firstElementChild!;
  // Leaving the trigger for the gap starts the hide; reaching the card must cancel it.
  trigger.dispatchEvent(new FakeEvent("mouseout", { bubbles: true, relatedTarget: doc.body }));
  inCard.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  runTimers(500);
  assert.equal(hoverCard.hidden, false);

  inCard.dispatchEvent(new FakeEvent("mouseout", { bubbles: true, relatedTarget: doc.body }));
  runTimers(500);
  assert.equal(hoverCard.hidden, true);
});

test("the hover card opens beside what the pointer moved onto, never under a resting pointer", async () => {
  const { doc, runTimers, fireKey } = await bootApp();
  const hoverCard = doc.getElementById("hover-card")!;
  const railList = doc.getElementById("rail-list")!;
  const trigger = () => railList.querySelector("[data-entity]")!;
  const hover = () => {
    trigger().dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
    runTimers(500);
  };

  // A key press redraws the rail under the resting pointer: no card.
  trigger().dispatchEvent(new FakeEvent("mousemove", { bubbles: true, clientX: 40, clientY: 20 }));
  fireKey(railList, "j");
  hover();
  assert.equal(hoverCard.hidden, true);

  trigger().dispatchEvent(new FakeEvent("mousemove", { bubbles: true, clientX: 41, clientY: 20 }));
  hover();
  assert.equal(hoverCard.hidden, false);
  // Every fake rect is 0..200 × 0..50, so the card sits right of its trigger, inside the viewport margin.
  assert.equal(hoverCard.style.left, "206px");
  assert.equal(hoverCard.style.top, "8px");

  hoverCard.firstElementChild!.dispatchEvent(new FakeEvent("mouseout", { bubbles: true, relatedTarget: doc.body }));
  runTimers(500);
  assert.equal(hoverCard.hidden, true);
  // Nor does a click, or the dialog it closes, open one.
  railList.dispatchEvent(new FakeEvent("mousedown", { bubbles: true }));
  hover();
  assert.equal(hoverCard.hidden, true);
});

test("topology view scrolls #topology-view on stage nav and gates nav.right section unfold on rail focus", async () => {
  const { doc, page, getState } = await bootApp();
  const topo = doc.getElementById("topology-view")!;
  getState().view = "topology";
  getState().focusPane = "stage";
  const secKey = getState().railItems.find((it: { kind: string }) => it.kind === "section")!.key;
  getState().pointKey = secKey;

  vm.runInContext('executeCommand("nav.down")', page);
  assert.equal(topo.scrolledBy.length, 1);
  assert.equal(topo.scrolledBy[0].top, 96);

  // With stage focused, nav.right must NOT unfold a sidebar section.
  assert.equal(getState().folded.has(secKey), true);
  vm.runInContext('executeCommand("nav.right")', page);
  assert.equal(getState().folded.has(secKey), true);
});

test("malformed location hash does not block startup, and 401 gates SSE until #token= hashchange", async () => {
  const malformed = await bootApp({ hash: "#session=%E0%A4%A" });
  assert.equal(malformed.getState().graph.version, 1);
  assert.equal(malformed.eventSources.length, 1);

  let signedIn = false;
  const g = sampleGraph();
  const unauth = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/login" && init?.method === "POST") {
        signedIn = true;
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (!signedIn) {
        return { ok: false, status: 401, json: async () => ({ error: "unauthorized" }) };
      }
      if (url === "/api/config") {
        return { ok: true, status: 200, json: async () => ({ harnesses: [] }) };
      }
      if (url === "/api/graph") {
        return { ok: true, status: 200, json: async () => g };
      }
      if (url.includes("/conversation")) {
        return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });
  assert.equal(unauth.eventSources.length, 0, "must not open EventSource while unauthenticated");
  assert.equal(unauth.doc.getElementById("status")!.textContent, "Not signed in.");
  assert.equal(unauth.doc.getElementById("notice")!.hidden, false);

  unauth.triggerHashChange("#token=deadbeef");
  await unauth.flushMicrotasks();
  assert.ok(unauth.fetchCalls.some((c) => c.url === "/api/login"), "hashchange #token= must POST /api/login");
  assert.equal(unauth.eventSources.length, 1, "EventSource should open after hashchange sign-in");
  assert.equal(unauth.doc.getElementById("notice")!.hidden, true);
  assert.equal(unauth.getState().configLoaded, true);
});

test("notices stack instead of overwriting each other; errors are alerts and can be dismissed", async () => {
  const { doc, page, eventSources, runTimers } = await bootApp();
  const notice = doc.getElementById("notice")!;
  eventSources[0].emit("error");
  vm.runInContext('notifyError("Action failed (500)")', page);
  assert.match(notice.textContent, /Disconnected/);
  assert.match(notice.textContent, /Action failed/);

  const alert = notice.querySelector('[role="alert"]')!;
  assert.match(alert.textContent, /Action failed/);
  assert.ok(alert.classList.contains("is-error"));
  assert.equal(notice.querySelector('[role="status"]')!.classList.contains("is-error"), false);
  alert.querySelector("button")!.click();
  assert.doesNotMatch(notice.textContent, /Action failed/);
  assert.equal(notice.hidden, false);

  // An error that times out leaves the connection notice standing.
  vm.runInContext('notifyError("Switchboard daemon did not answer.")', page);
  runTimers(5000);
  assert.doesNotMatch(notice.textContent, /did not answer/);
  assert.match(notice.textContent, /Disconnected/);
});

test("SSE reconnect reloads config and version-1 graph, backs off when closed, prunes acp partials, and coalesces partial rAF", async () => {
  let configOk = false;
  let graphLoads = 0;
  let daemonTitle = "Primary session";
  const app = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/config") {
        if (!configOk) return { ok: false, status: 503, json: async () => ({}) };
        return { ok: true, status: 200, json: async () => ({ harnesses: [{ harness: "omp", program: "omp", missing: null }] }) };
      }
      if (url === "/api/graph") {
        graphLoads += 1;
        const g = sampleGraph();
        g.sessions[0].title = daemonTitle;
        return { ok: true, status: 200, json: async () => g };
      }
      if (url.includes("/conversation")) {
        return { ok: true, status: 200, json: async () => ({ turns: [{ id: "t1", role: "user", text: "hi" }], earlier: null }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  assert.equal(graphLoads, 1);
  assert.equal(app.getState().configLoaded, false);
  const es1 = app.eventSources[0];

  // Transient disconnect shows offline status & notice; reconnect forces reload even when restarted daemon emits version: 1.
  es1.emit("error");
  assert.equal(app.doc.getElementById("notice")!.hidden, false);
  assert.match(app.doc.getElementById("status")!.textContent, /Reconnecting/);

  configOk = true;
  daemonTitle = "Restarted daemon title";
  es1.emit("open");
  await app.flushMicrotasks();
  assert.equal(graphLoads, 2, "onopen after disconnect must force loadGraph even at version 1");
  assert.equal(app.getState().configLoaded, true, "onopen must retry loadConfig when not yet loaded");
  assert.equal(app.getState().graph.sessions[0].title, "Restarted daemon title");
  assert.equal(app.doc.getElementById("notice")!.hidden, true);

  // Rapid partial frames coalesce into a single rAF render, and acp idle prunes stale partial.
  es1.emit("acp", JSON.stringify({ sessions: [{ session: "s1", working: true }], permissions: [] }));
  for (let i = 1; i <= 5; i += 1) {
    es1.emit("partial", JSON.stringify({ session: "s1", text: `chunk-${i}` }));
  }
  const slotBody = app.doc.querySelector("#slot-0 > .slot-body")!;
  assert.ok(!slotBody.textContent.includes("chunk-5"), "partial should wait for requestAnimationFrame");
  app.runRaf();
  assert.ok(slotBody.textContent.includes("chunk-5"), "coalesced rAF should render latest partial chunk");

  es1.emit("acp", JSON.stringify({ sessions: [{ session: "s1", working: false }], permissions: [] }));
  assert.equal(app.getState().partials.has("s1"), false, "acp idle event must prune state.partials");

  // Closed EventSource schedules bounded backoff reconnect.
  es1.readyState = FakeEventSource.CLOSED;
  es1.emit("error");
  assert.equal(app.eventSources.length, 1);
  app.runTimers(2000);
  await app.flushMicrotasks();
  assert.equal(app.eventSources.length, 2, "closed EventSource should reconnect after backoff timer");
});

test("chat and review fetches recover from failure, follow up mid-flight updates, and preserve turn DOM on activeTool changes", async () => {
  let convCalls = 0;
  let releaseFirstConv!: () => void;
  let reviewCalls = 0;
  const g = sampleGraph();
  const app = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) {
        convCalls += 1;
        if (convCalls === 1) {
          return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        }
        if (convCalls === 2) {
          await new Promise<void>((r) => {
            releaseFirstConv = r;
          });
          return { ok: true, status: 200, json: async () => ({ turns: [{ id: "t1", role: "user", text: "first" }], earlier: null }) };
        }
        return {
          ok: true,
          status: 200,
          json: async () => ({
            turns: [
              { id: "t1", role: "user", text: "first" },
              { id: "t2", role: "user", text: "second" },
            ],
            earlier: null,
          }),
        };
      }
      if (url.includes("/review")) {
        reviewCalls += 1;
        if (reviewCalls === 1) return { ok: false, status: 500, json: async () => ({}) };
        return {
          ok: true,
          status: 200,
          json: async () => ({ state: "noChanges", scope: { basis: "sessionStart", branch: "feat/wal", head: "abcdef1" } }),
        };
      }
      if (url.includes("/leverage")) {
        return { ok: false, status: 500, json: async () => ({}) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Initial conversation 500 must NOT poison seen, so next render retries.
  assert.equal(convCalls, 1);
  assert.equal(vm.runInContext("paneChat.seen", app.page), null);

  // Trigger retry (call #2) and bump session.modified while call #2 is still in flight.
  vm.runInContext("render()", app.page);
  assert.equal(convCalls, 2);
  g.sessions[0].modified += 5000;
  releaseFirstConv();
  await app.flushMicrotasks();
  assert.equal(convCalls, 3, "mid-flight modified bump must trigger one follow-up conversation fetch");

  // Changing link activeTool must NOT rebuild turn DOM nodes in drawPaneChat.
  const firstTurnEl = app.doc.querySelector("#slot-0 > .slot-body .turn.user")!;
  assert.ok(firstTurnEl, "expected rendered turn node");
  app.eventSources[0].emit("links", JSON.stringify([{ session: "s1", working: true, activeTool: "bash", queued: [] }]));
  assert.ok(
    app.doc.querySelector("#slot-0 > .slot-body .turn.user") === firstTurnEl,
    "activeTool change must preserve existing turn DOM nodes",
  );

  // Switch to Review tab: initial 500 renders Retry button without looping or poisoning seen.
  vm.runInContext('showSlotTab("review")', app.page);
  await app.flushMicrotasks();
  assert.equal(reviewCalls, 1, "failed review fetch must not loop immediately");
  assert.equal(vm.runInContext("paneReview.seen", app.page), null);
  const retryBtn = app.doc.querySelectorAll("#slot-0 > .slot-body button").find((b) => b.textContent === "Retry");
  assert.ok(retryBtn, "expected Retry button when initial review load fails");
  retryBtn.click();
  await app.flushMicrotasks();
  assert.equal(reviewCalls, 2);
  assert.ok(app.doc.querySelector("#slot-0 > .slot-body")!.textContent.includes("made no commit"));
});

test("leaving a session aborts its conversation read, and live refreshes cap held turns without breaking paging back", async () => {
  const g = sampleGraph();
  let s1Signal: AbortSignal | undefined;
  const transcript = Array.from({ length: 30 }, (_, i) => ({ id: `t${i}`, role: "user", text: `turn ${i}` }));
  const grow = (count: number) => {
    for (let i = 0; i < count; i += 1) {
      const n = transcript.length;
      transcript.push({ id: `t${n}`, role: "user", text: `turn ${n}` });
    }
  };
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/api/sessions/s1/conversation")) {
        const signal = init?.signal as AbortSignal;
        s1Signal = signal;
        return new Promise<never>((_, reject) => {
          signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
        });
      }
      if (url.includes("/api/sessions/s2/conversation")) {
        const before = new URL(url, "http://switchboard").searchParams.get("before");
        const end = before ? transcript.findIndex((t) => t.id === before) : transcript.length;
        const start = Math.max(0, end - 30);
        const page = { turns: transcript.slice(start, end), earlier: start > 0 ? transcript[start].id : null };
        return { ok: true, status: 200, json: async () => page };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });
  const body = () => app.doc.querySelector("#slot-0 > .slot-body")!;
  const held = (expr: string) => vm.runInContext(`paneChat.${expr}`, app.page);

  assert.ok(s1Signal, "s1's conversation read is in flight");
  assert.equal(s1Signal.aborted, false);
  vm.runInContext('openTarget({ type: "session", id: "s2", scope: "live" })', app.page);
  await app.flushMicrotasks();
  assert.equal(s1Signal.aborted, true, "leaving s1 aborts its conversation read");
  assert.equal(held("key"), "live:s2");
  assert.equal(held("failed"), null);
  assert.doesNotMatch(body().textContent, /Could not read the conversation/);
  assert.equal(held("turns.length"), 30);

  const s2 = g.sessions.find((s) => s.id === "s2")!;
  const refresh = async (count: number) => {
    grow(count);
    s2.modified += 1000;
    vm.runInContext("render()", app.page);
    await app.flushMicrotasks();
  };
  for (let round = 0; round < 15; round += 1) {
    await refresh(20);
    assert.ok(held("turns.length") <= 200, "live refreshes keep at most PANE_TURNS_MAX turns");
  }
  assert.equal(held("turns.length"), 200);
  assert.equal(held("turns[0].id"), "t130");
  assert.equal(held("earlier"), "t130", "trimming points paging back at the first kept turn");

  // Paging back resumes right before the first kept turn, and the next live refresh keeps what it loaded.
  const earlierBtn = body().querySelectorAll("button").find((b) => b.textContent === "Show earlier turns");
  assert.ok(earlierBtn, "trimmed pane offers earlier turns");
  earlierBtn.click();
  await app.flushMicrotasks();
  assert.equal(held("turns.length"), 230);
  assert.equal(held("turns[0].id"), "t100");
  assert.equal(held("earlier"), "t100");
  await refresh(20);
  assert.equal(held("turns.length"), 250);
  assert.equal(held("turns[0].id"), "t100");
});

test("a run of calls to one tool folds into one row, with paths relative to the session", async () => {
  const { page } = await bootApp();
  const call = (detail: string) => ({ kind: "tool", name: "read_file", detail, result: "ok", failed: false });
  const turn = {
    id: "t9",
    role: "assistant",
    earlierSteps: 0,
    steps: [
      call("/work/repo/src/a.rs"),
      call("/work/repo/src/a.rs"),
      call("/elsewhere/b.rs"),
      { kind: "text", text: "done" },
      { kind: "tool", name: "bash", detail: "cargo test", result: "ok", failed: false },
    ],
  };
  const node = vm.runInContext(
    `renderTurnNode({ id: "s9", cwd: "/work/repo/", worktree: { path: "/work/repo" } }, "live", ${JSON.stringify(turn)}, false, () => {})`,
    page,
  );
  const rows = node.children.filter((child: { tagName: string }) => child.tagName === "DETAILS");
  assert.equal(rows.length, 2, "three read_file calls fold into one row beside the lone bash call");
  const run = rows[0].children[0].textContent;
  assert.match(run, /^read_file×3src\/a\.rs, \/elsewhere\/b\.rs$/);
  assert.equal(rows[0].children.length, 4, "the run keeps each call inside it");
});

test("entity panes avoid refetches on unrelated graph ticks, preserve mid-fetch scroll, cache sightings, memoize topology, cap LRU, and update watch rows", async () => {
  let diffCalls = 0;
  let objCalls = 0;
  let sightingCalls = 0;
  let svgCalls = 0;
  let releaseSecondDiff!: () => void;
  const g = sampleGraph({
    watches: [
      {
        id: "w1",
        status: "active",
        repeat: "once",
        rawText: "when ci done",
        targetSession: "s1",
        fireCount: 0,
        trigger: { condition: "CI done", promptTemplate: "check", on: ["ci"] },
      },
    ],
  });

  const app = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/worktrees/wt-1/diff") {
        diffCalls += 1;
        if (diffCalls === 2) {
          await new Promise<void>((r) => {
            releaseSecondDiff = r;
          });
        }
        return { ok: true, status: 200, json: async () => ({ files: [] }) };
      }
      if (url.startsWith("/api/objects/pr-1/sightings/")) {
        sightingCalls += 1;
        return { ok: true, status: 200, json: async () => ({ text: "Excerpt text", partial: false }) };
      }
      if (url.startsWith("/api/objects/pr-1")) {
        objCalls += 1;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ...g.objects[0],
            key: "acme/turso#42",
            title: "#42 Fix WAL race",
            sessions: [
              {
                session: "s1",
                title: "Primary session",
                kind: "branch",
                sightings: [
                  { index: 0, kind: "branch", entryId: "e0" },
                  { index: 1, kind: "viewed", entryId: "e1" },
                  { index: 2, kind: "viewed", entryId: "e2" },
                  { index: 3, kind: "viewed", entryId: "e3" },
                ],
              },
            ],
          }),
        };
      }
      if (url.startsWith("/graph.svg")) {
        svgCalls += 1;
        return { ok: true, status: 200, text: async () => "<svg></svg>" };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // 1. Worktree pane: unrelated graph version bump triggers 0 refetches; scroll during in-flight diff survives.
  vm.runInContext('openTarget({ type: "worktree", id: "wt-1", scope: "live" })', app.page);
  await app.flushMicrotasks();
  assert.equal(diffCalls, 1);

  g.version = 2;
  g.sessions[1].title = "Unrelated update";
  vm.runInContext("render()", app.page);
  await app.flushMicrotasks();
  assert.equal(diffCalls, 1, "unrelated graph.version bump must not refetch /diff");

  // Mutate wt-1 dirtyCount to trigger diff refresh #2, scroll while fetch is in flight, then resolve.
  g.version = 3;
  g.worktrees[0].dirtyCount = 2;
  vm.runInContext("render()", app.page);
  assert.equal(diffCalls, 2);
  const wtBodyBefore = app.doc.querySelector("#slot-0 > .slot-body")!;
  wtBodyBefore.scrollTop = 340;
  releaseSecondDiff();
  await app.flushMicrotasks();
  assert.equal(
    app.doc.querySelector("#slot-0 > .slot-body")!.scrollTop,
    340,
    "scrollTop captured after await must preserve scroll made during in-flight fetch",
  );

  // 2. Object pane: unrelated graph bump triggers 0 refetches, and expanded sighting survives re-render.
  vm.runInContext('openTarget({ type: "object", id: "pr-1", scope: "live" })', app.page);
  await app.flushMicrotasks();
  assert.equal(objCalls, 1);
  assert.equal(sightingCalls, 3, "first 3 sightings load eagerly");
  const showBtn = app.doc.querySelectorAll("#slot-0 button").find((b) => b.textContent === "Show excerpt");
  assert.ok(showBtn, "4th sighting starts collapsed");
  showBtn.click();
  await app.flushMicrotasks();
  assert.equal(sightingCalls, 4);

  // Unrelated graph tick -> 0 refetches.
  g.version = 4;
  g.sessions[1].modified += 1000;
  vm.runInContext("render()", app.page);
  await app.flushMicrotasks();
  assert.equal(objCalls, 1, "unrelated graph.version bump must not refetch /api/objects/:id");

  // Toggling includeMentioned re-renders pane from cache (0 object/sighting refetches) and keeps 4th sighting expanded.
  vm.runInContext("state.graphIncludeMentioned = true; render()", app.page);
  await app.flushMicrotasks();
  assert.equal(objCalls, 1, "graph toggle should reuse objectDetailCache");
  assert.equal(sightingCalls, 4, "expanded sightings should reuse sightingCache across re-renders");
  assert.equal(
    app.doc.querySelectorAll("#slot-0 button").some((b) => b.textContent === "Show excerpt"),
    false,
    "previously expanded sighting must remain expanded",
  );

  // 3. Topology Global Map memoizes /graph.svg across links/acp SSE updates at same graph version.
  vm.runInContext('state.view = "topology"; state.graphMode = "global"; render()', app.page);
  await app.flushMicrotasks();
  assert.equal(svgCalls, 1);
  app.eventSources[0].emit("links", JSON.stringify([]));
  app.eventSources[0].emit("acp", JSON.stringify({ sessions: [], permissions: [] }));
  await app.flushMicrotasks();
  assert.equal(svgCalls, 1, "links/acp SSE events must not refetch /graph.svg when version & filters are unchanged");

  // 4. fullEntries bounded LRU stays <= 32 entries and <= FULL_ENTRIES_CHARS_MAX characters.
  vm.runInContext("for (let i = 0; i < 40; i += 1) cacheFullEntry(`k${i}`, `v${i}`);", app.page);
  assert.equal(vm.runInContext("fullEntries.size", app.page), 32);
  assert.equal(vm.runInContext('fullEntries.has("k0")', app.page), false);
  assert.equal(vm.runInContext('fullEntries.has("k39")', app.page), true);
  vm.runInContext(
    'cacheFullEntry("big1", "x".repeat(FULL_ENTRIES_CHARS_MAX / 2)); cacheFullEntry("big2", "x".repeat(FULL_ENTRIES_CHARS_MAX / 2))',
    app.page,
  );
  assert.equal(vm.runInContext('fullEntries.has("big1") && fullEntries.has("big2")', app.page), true);
  assert.equal(vm.runInContext('fullEntries.has("k39")', app.page), false, "oldest entries go once the size bound is passed");
  vm.runInContext('cacheFullEntry("huge", "x".repeat(FULL_ENTRIES_CHARS_MAX + 1))', app.page);
  assert.equal(
    vm.runInContext('[...fullEntries.keys()].join(",")', app.page),
    "huge",
    "an entry over the bound on its own is kept, alone",
  );

  // 5. Watch rail row updates when repeat / condition / target session title change.
  vm.runInContext('setRailMode("watches")', app.page);
  assert.ok(app.doc.getElementById("rail-list")!.textContent.includes("CI done"));
  assert.equal(app.doc.getElementById("rail-list")!.textContent.includes("standing"), false);
  g.watches[0].repeat = "standing";
  g.watches[0].trigger.condition = "PR approved";
  g.sessions[0].title = "Renamed target";
  vm.runInContext("render()", app.page);
  const watchText = app.doc.getElementById("rail-list")!.textContent;
  assert.ok(watchText.includes("PR approved"));
  assert.ok(watchText.includes("standing"));
  assert.ok(watchText.includes("Renamed target"));
});

test("markdown avoids nested buttons in links and refLink enforces path and non-digit boundaries", async () => {
  const actions: Array<Record<string, unknown>> = [];
  const g = sampleGraph({
    objects: [
      ...sampleGraph().objects,
      {
        id: "pr-myfoo",
        kind: "pullRequest",
        label: "myfoo/bar#1 other org",
        url: "https://github.com/myfoo/bar/pull/1",
        repository: "myfoo/bar",
        state: "open",
        authored: false,
        reviewRequested: false,
      },
      {
        id: "pr-ten",
        kind: "pullRequest",
        label: "foo/bar#10 ten",
        url: "https://github.com/foo/bar/pull/10",
        repository: "foo/bar",
        state: "open",
        authored: false,
        reviewRequested: false,
      },
    ],
  });
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/actions") {
        actions.push(JSON.parse(String(init?.body ?? "{}")));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: true, status: 200, json: async () => ({ ...g.objects[0], key: "acme/turso#42", title: "#42", sessions: [] }) };
    },
  });

  const md = vm.runInContext(
    'renderMarkdown("<https://example.com> and [open /abs/file.rs](https://example.com) and [`acme/turso#42`](https://example.com)")',
    app.page,
  );
  assert.equal(md.querySelector("button button"), null, "links must not contain nested <button>");
  assert.equal(md.querySelectorAll("button").length, 3);

  // foo/bar#1 must NOT falsely match myfoo/bar/pull/1 or foo/bar#10; falls back to GitHub URL.
  const missBtn = vm.runInContext('refLink("foo/bar#1")', app.page);
  missBtn.click();
  await app.flushMicrotasks();
  assert.equal(actions.length, 1);
  assert.equal(actions[0].type, "openUrl");
  assert.equal(actions[0].url, "https://github.com/foo/bar/issues/1");

  // acme/turso#42 matches pr-1 internally via refObjects index.
  const hitBtn = vm.runInContext('refLink("acme/turso#42")', app.page);
  hitBtn.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().slot.target.type, "object");
  assert.equal(app.getState().slot.target.id, "pr-1");
});

test("shared composer isolates busy state, gates fork navigation, protects in-flight edits from transform, guards steer and ACP warm", async () => {
  let releaseSend!: () => void;
  let releaseTransform!: () => void;
  const g = sampleGraph();
  g.sessions[0].controlMode = "externalLiveTui";
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/transform") {
        await new Promise<void>((r) => {
          releaseTransform = r;
        });
        return { ok: true, status: 200, json: async () => ({ transformed: "REWRITTEN", steps: [{ name: "tighten" }] }) };
      }
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "sessionPrompt" && body.session === "s1") {
          await new Promise<void>((r) => {
            releaseSend = r;
          });
          g.sessions.push({ ...g.sessions[0], id: "s1-fork", title: "Forked" });
          return { ok: true, status: 200, json: async () => ({ ok: true, sessionId: "s1-fork" }) };
        }
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  const form = app.doc.querySelector("#slot-0 > .composer")!;
  const ta = form.querySelector("textarea")!;
  const sendBtn = form.querySelector(".btn.primary")!;
  const transformBtn = form.querySelector(".transform-run")!;
  const statusEl = form.querySelector(".composer-status")!;

  // 1. Send on s1 while switching to s2: s2 Send stays enabled, and s1's fork does NOT hijack s2!
  ta.value = "hello fork";
  form.requestSubmit();
  assert.equal(sendBtn.disabled, true);
  vm.runInContext('openTarget({ type: "session", id: "s2", scope: "live" })', app.page);
  await app.flushMicrotasks();
  assert.equal(sendBtn.disabled, false, "switching to idle s2 must not stay locked by s1 send");

  // Focusing s2 when s2 is already connected in state.acp.sessions must NOT stick "Connecting ACP…".
  app.getState().acp = { sessions: [{ session: "s2", working: false, supportsSteering: true }], permissions: [] };
  ta.focus();
  assert.equal(statusEl.textContent, "", "already-connected ACP session must not show stuck Connecting ACP…");

  // Resolve s1's fork-on-send while viewing s2 -> must stay on s2.
  releaseSend();
  await app.flushMicrotasks();
  assert.equal(app.getState().slot.target.id, "s2", "fork response for s1 must not hijack navigation away from s2");

  // 2. Transform in flight must NOT clobber edits typed by user before response arrives.
  ta.value = "initial draft";
  transformBtn.click();
  ta.value = "user typed newer text";
  releaseTransform();
  await app.flushMicrotasks();
  assert.equal(ta.value, "user typed newer text");
  assert.match(statusEl.textContent, /Transform skipped/);

  // 3. mode.steer on idle s2 (modeSelect hidden) must NOT enter steer mode or flip button to Steer.
  ta.blur();
  vm.runInContext('executeCommand("mode.steer")', app.page);
  assert.equal(app.getState().mode, "insert");
  assert.equal(sendBtn.textContent, "Send");

  // When s2 becomes working + steerable, mode.steer enters STEER mode and syncs button to "Steer".
  app.getState().acp = { sessions: [{ session: "s2", working: true, supportsSteering: true }], permissions: [] };
  vm.runInContext("render()", app.page);
  ta.blur();
  vm.runInContext('executeCommand("mode.steer")', app.page);
  assert.equal(app.getState().mode, "steer");
  assert.equal(sendBtn.textContent, "Steer");

  // 4. insertMentionIntoActiveComposer uses draftInto and focuses composer.
  ta.blur();
  vm.runInContext('insertMentionIntoActiveComposer("@pr#42")', app.page);
  assert.ok(ta.value.includes("@pr#42"));
  assert.ok(app.doc.activeElement === ta);
});

const sessionCommands = {
  commands: [
    { name: "compact", description: "Compact the context", hint: "[focus]", source: "builtin", runs: "switchboard" },
    { name: "effort", aliases: ["thinking"], hint: "[level]", source: "builtin", runs: "switchboard" },
    { name: "share", description: "Share the session", source: "builtin", runs: "terminal" },
    { name: "review", source: "skill", runs: "agent" },
  ],
};

test("the reply box completes a session's slash commands, shows its magic words, and pastes a terminal-only command into the terminal", async () => {
  const g = sampleGraph();
  // The first paste times out without saying whether it landed.
  const pasteAnswers = [
    { ok: false, status: 504, json: async () => ({ error: "the terminal did not answer" }) },
    { ok: true, status: 204 },
  ];
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/sessions/s1/commands") return { ok: true, status: 200, json: async () => sessionCommands };
      if (url === "/api/magic-words") {
        return { ok: true, status: 200, json: async () => ({ magicWords: [{ word: "ultrathink", hue: [0, 330] }] }) };
      }
      if (url === "/api/sessions/s1/control") return pasteAnswers.shift()!;
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "sessionPrompt" && body.text === "/share") {
          return {
            ok: false,
            status: 409,
            json: async () => ({ error: "/share runs only in the terminal", code: "terminalOnly", command: "share" }),
          };
        }
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });
  const form = app.doc.querySelector("#slot-0 > .composer")!;
  const ta = form.querySelector("textarea")!;
  const menu = form.querySelector(".textbox-menu")!;
  const statusEl = form.querySelector(".composer-status")!;
  const pasteBtn = form.querySelector(".composer-paste")!;
  const type = (text: string) => {
    ta.value = text;
    ta.selectionStart = text.length;
    ta.selectionEnd = text.length;
    ta.dispatchEvent(new FakeEvent("input"));
  };
  const options = () => menu.children.filter((c): c is FakeElement => c instanceof FakeElement);
  const calls = (url: string) => app.fetchCalls.filter((c) => c.url === url);
  const chips = form.querySelector(".magic-words")!;

  // Magic words show for prose, without asking the session for its commands.
  ta.focus();
  type("please ultrathink, not `ultrathink`");
  await app.flushMicrotasks();
  assert.equal(chips.hidden, false);
  assert.deepEqual(
    chips.children.map((c) => (c as FakeElement).textContent),
    ["ultrathink"],
  );
  assert.match((chips.children[0] as FakeElement).style.backgroundImage, /^linear-gradient\(90deg, hsl\(0 90% 62%\)/);
  assert.equal(calls("/api/sessions/s1/commands").length, 0, "commands are asked for only once one is typed");

  type("/");
  assert.equal(menu.hidden, true, "nothing is listed before the session's commands arrive");
  assert.equal(ta.getAttribute("aria-expanded"), "false");
  await app.flushMicrotasks();
  assert.equal(calls("/api/sessions/s1/commands").length, 1);
  assert.equal(menu.hidden, false);
  assert.equal(ta.getAttribute("aria-expanded"), "true");
  assert.deepEqual(
    options().map((o) => [o.getAttribute("role"), o.querySelector(".textbox-menu-token")!.textContent]),
    [
      ["option", "/compact"],
      ["option", "/effort"],
      ["option", "/share"],
      ["option", "/review"],
    ],
  );
  assert.equal(options()[0].querySelector(".textbox-menu-note")!.textContent, "Compact the context");
  assert.equal(options()[0].querySelector(".grey-pill")!.textContent, "Switchboard");
  assert.equal(options()[2].querySelector(".grey-pill")!.textContent, "terminal only");
  assert.equal(options()[3].querySelector(".grey-pill"), null, "the agent's own commands need no badge");
  app.fireKey(ta, "ArrowDown");
  assert.equal(ta.getAttribute("aria-activedescendant"), options()[1].id);
  // An alias finds the command it stands for, and Enter takes it.
  type("/thi");
  assert.deepEqual(
    options().map((o) => o.querySelector(".textbox-menu-token")!.textContent),
    ["/effort"],
  );
  const take = app.fireKey(ta, "Enter");
  assert.equal(take.defaultPrevented, true);
  assert.equal(ta.value, "/effort ");
  assert.equal(menu.hidden, true);
  assert.equal(app.fetchCalls.filter((c) => c.url === "/api/actions").length, 0, "taking a command sends nothing");

  // Esc closes the list and stays in INSERT.
  type("/");
  assert.equal(menu.hidden, false);
  app.fireKey(ta, "Escape");
  assert.equal(menu.hidden, true);
  assert.equal(ta.getAttribute("aria-expanded"), "false");
  assert.equal(app.getState().mode, "insert");

  // A command only the terminal runs is refused, kept, and offered to the terminal.
  type("/share");
  app.fireKey(ta, "Escape");
  form.requestSubmit();
  await app.flushMicrotasks();
  assert.equal(ta.value, "/share");
  assert.match(statusEl.textContent, /Not sent: \/share runs only in the terminal/);
  assert.equal(pasteBtn.hidden, false);
  pasteBtn.click();
  await app.flushMicrotasks();
  assert.match(statusEl.textContent, /Not pasted: the terminal did not answer/);
  assert.equal(ta.value, "/share");
  assert.equal(pasteBtn.hidden, false);
  // Trying again names the same paste, so one that did land is not pasted twice.
  pasteBtn.click();
  await app.flushMicrotasks();
  const pastes = calls("/api/sessions/s1/control").map((c) => JSON.parse(String(c.init?.body)));
  assert.equal(pastes.length, 2);
  assert.deepEqual(pastes[0], { kind: "paste", text: "/share", id: pastes[0].id });
  assert.equal(typeof pastes[0].id, "string");
  assert.equal(pastes[1].id, pastes[0].id);
  assert.equal(ta.value, "");
  assert.match(statusEl.textContent, /waiting in the terminal's composer/);
  assert.equal(pasteBtn.hidden, true);

  // Only omp reads magic words.
  vm.runInContext('openTarget({ type: "session", id: "s2", scope: "live" })', app.page);
  await app.flushMicrotasks();
  type("please ultrathink");
  assert.equal(chips.hidden, true);
});

test("the session header shows the model, thinking level and modes, and the chat shows what a daemon-run session holds queued", async () => {
  const app = await bootApp();
  await app.flushMicrotasks();
  const head = () => app.doc.querySelector("#slot-0 > .slot-head")!.textContent;
  const body = () => app.doc.querySelector("#slot-0 > .slot-body")!.textContent;

  app.getState().links = new Map([
    [
      "s1",
      {
        session: "s1",
        working: false,
        model: "anthropic/claude-opus-4-5",
        thinking: "high",
        modes: { plan: "active", goal: "paused" },
      },
    ],
  ]);
  vm.runInContext("render()", app.page);
  assert.match(head(), /claude-opus-4-5 · high/);
  assert.match(head(), /plan/);
  assert.match(head(), /goal paused/);

  app.getState().links = new Map();
  app.getState().acp = {
    sessions: [
      {
        session: "s1",
        working: true,
        supportsSteering: true,
        protocol: "ompRpc",
        model: "openai/gpt-5",
        thinking: "medium",
        queued: ["then run the tests"],
      },
    ],
    permissions: [],
  };
  vm.runInContext("render()", app.page);
  assert.match(head(), /gpt-5 · medium/);
  assert.doesNotMatch(head(), /plan/);
  assert.match(body(), /Queued follow-up/);
  assert.match(body(), /then run the tests/);
});

test("omp's output for a command it ran shows under the turns as plain text until dismissed, and newer output shows again", async () => {
  const app = await bootApp();
  await app.flushMicrotasks();
  const block = () => app.doc.querySelector("#slot-0 > .slot-body .command-output");
  const printed = (seq: number, text: string) => {
    app.getState().acp = {
      sessions: [{ session: "s1", working: false, protocol: "ompRpc", commandOutput: { seq, text } }],
      permissions: [],
    };
    vm.runInContext("render()", app.page);
  };

  printed(3, "<b>Context</b> 12% used\n  system 4k");
  const shown = block()!;
  assert.match(shown.querySelector(".who")!.textContent, /^omp:/);
  const pre = shown.querySelector("pre")!;
  assert.equal(pre.textContent, "<b>Context</b> 12% used\n  system 4k");
  assert.equal(pre.querySelector("b"), null, "the output is text, not markup");

  shown.querySelector("button")!.click();
  assert.equal(block(), null);
  // The same output, sent again with the next update, stays dismissed.
  printed(3, "<b>Context</b> 12% used\n  system 4k");
  assert.equal(block(), null);

  printed(4, "Usage: 3 requests");
  assert.equal(block()!.querySelector("pre")!.textContent, "Usage: 3 requests");
});

test("review note preserves element and caret across updates, disables while recording, and resets mode on detach", async () => {
  let releaseVerdict!: () => void;
  let verdictCalls = 0;
  const g = sampleGraph();
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.includes("/leverage")) return { ok: false, status: 404, json: async () => ({}) };
      if (url.includes("/review")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            scope: { basis: "sessionStart", branch: "feat/wal", head: "abcdef1", worktree: "/u/src/turso" },
            plan: { range: { kind: "session" }, pass: { kind: "full" }, files: [], dirs: [], only: [], exclude: [] },
            files: [
              {
                path: "src/lib.rs",
                owner: { kind: "session", session: "s1" },
                blocks: [{ hash: "h1", kind: "function", change: "modified", startLine: 0, endLine: 4, text: "fn f() {}", said: null }],
              },
            ],
          }),
        };
      }
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "reviewMark") {
          verdictCalls += 1;
          await new Promise<void>((r) => {
            releaseVerdict = r;
          });
          return { ok: true, status: 200, json: async () => ({ ok: true, feedback: { state: "none" } }) };
        }
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  vm.runInContext('showSlotTab("review")', app.page);
  await app.flushMicrotasks();
  vm.runInContext('giveReviewVerdict("comment")', app.page);
  const noteInput = app.doc.querySelector(".review-note-text")!;
  assert.ok(noteInput, "expected review note textarea");
  noteInput.value = "check error path";
  noteInput.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  noteInput.setSelectionRange(6, 11);
  noteInput.scrollTop = 28;
  assert.equal(app.getState().mode, "insert");

  // Unrelated dirtyCount update must preserve exact textarea node, caret selection, and scrollTop.
  g.sessions[0].worktree!.dirtyCount = 5;
  vm.runInContext("render()", app.page);
  const afterUpdate = app.doc.querySelector(".review-note-text")!;
  assert.ok(afterUpdate === noteInput, "review note textarea should stay mounted across unrelated updates");
  assert.equal(afterUpdate.selectionStart, 6);
  assert.equal(afterUpdate.selectionEnd, 11);
  assert.equal(afterUpdate.scrollTop, 28);

  // Submit note with Enter: textarea disables, shows "Recording…", and blocks duplicate submission.
  app.fireKey(afterUpdate, "Enter");
  assert.equal(verdictCalls, 1);
  const busyInput = app.doc.querySelector(".review-note-text")!;
  assert.equal(busyInput.disabled, true);
  assert.ok(app.doc.querySelector(".review-note")!.textContent.includes("Recording…"));
  app.fireKey(busyInput, "Enter");
  assert.equal(verdictCalls, 1, "busy review note must reject duplicate submit");

  // Completing verdict removes note form and resets mode to normal (not stranded in insert).
  releaseVerdict();
  await app.flushMicrotasks();
  assert.equal(app.doc.querySelector(".review-note-text"), null);
  assert.equal(app.getState().mode, "normal");

  // Also test composer removal resets insert mode cleanly when active session disappears.
  vm.runInContext('showSlotTab("chat")', app.page);
  await app.flushMicrotasks();
  const compTa = app.doc.querySelector("#slot-0 > .composer textarea")!;
  compTa.focus();
  assert.equal(app.getState().mode, "insert");
  g.sessions = [];
  vm.runInContext("render()", app.page);
  assert.equal(app.getState().mode, "normal", "detaching focused composer must reset mode to normal");
});

test("sheets report inline errors, inspect batch results/closed, protect external URLs in link sheet, rank ACT keys, and tag spawn closes", async () => {
  const actions: Array<Record<string, unknown>> = [];
  let releaseWatch!: () => void;
  const g = sampleGraph();
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        actions.push(body);
        if (body.type === "batchPrompt") {
          return {
            ok: true,
            status: 200,
            json: async () => ({ ok: true, results: [{ session: "s1", ok: false, error: "read-only" }] }),
          };
        }
        if (body.type === "batchCloseAcp") {
          return { ok: true, status: 200, json: async () => ({ ok: true, closed: [] }) };
        }
        if (body.type === "createWatch") {
          await new Promise<void>((r) => {
            releaseWatch = r;
          });
          return { ok: false, status: 500, json: async () => ({ error: "compiler offline" }) };
        }
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // 1. Batch prompt reports per-session failures inline in .sheet-status.is-error instead of closing.
  app.getState().marked.add("s1");
  vm.runInContext("openBatchPromptSheet()", app.page);
  const batchTa = app.doc.querySelector("#sheet-modal textarea")!;
  batchTa.value = "check status";
  app.doc.querySelector("#sheet-modal .btn.primary")!.click();
  await app.flushMicrotasks();
  assert.equal(app.doc.getElementById("sheet-backdrop")!.hidden, false, "sheet must stay open on partial/full failure");
  const batchErr = app.doc.querySelector("#sheet-modal .sheet-status.is-error")!;
  assert.ok(batchErr && !batchErr.hidden && batchErr.textContent.includes("read-only"));
  vm.runInContext("closeSheet()", app.page);

  // 2. batch.closeAcp does not silently clear marks when closed is empty.
  vm.runInContext('executeCommand("batch.closeAcp")', app.page);
  await app.flushMicrotasks();
  assert.equal(app.getState().marked.has("s1"), true);
  assert.match(app.doc.getElementById("notice")!.textContent, /No marked sessions/);

  // 3. Watch sheet guards against double submit and renders error inline.
  vm.runInContext("openWatchSheet()", app.page);
  const watchTa = app.doc.querySelector("#sheet-modal textarea")!;
  watchTa.value = "when ci passes";
  const watchBtn = app.doc.querySelector("#sheet-modal .btn.primary")!;
  watchBtn.click();
  watchBtn.click();
  assert.equal(actions.filter((a) => a.type === "createWatch").length, 1, "busy guard must prevent duplicate createWatch");
  releaseWatch();
  await app.flushMicrotasks();
  assert.ok(app.doc.querySelector("#sheet-modal .sheet-status.is-error")!.textContent.includes("compiler offline"));
  vm.runInContext("closeSheet()", app.page);

  // 4. Link sheet never lets single candidate override a typed URL or owner/repo#N.
  vm.runInContext('openLinkNodesSheet("session:s1")', app.page);
  const linkInput = app.doc.querySelector("#sheet-modal textarea")!;
  linkInput.value = "acme/turso#99";
  linkInput.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  app.doc.querySelector("#sheet-modal .btn.primary")!.click();
  await app.flushMicrotasks();
  const linkAction = actions.find((a) => a.type === "linkNodes");
  assert.equal(linkAction?.b, "acme/turso#99");

  // 5. ACT picker prioritizes exact item.key matches (typing 'o' puts Open in Browser first).
  vm.runInContext('openActOnUri("object:pr-1")', app.page);
  const pickerInput = app.doc.querySelector("#picker-box textarea")!;
  pickerInput.value = "o";
  pickerInput.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  assert.equal(app.getState().pickerItems[0].key, "o");
  assert.equal(app.getState().pickerItems[0].label, "Open in Browser");
  vm.runInContext("closePicker()", app.page);

  // 6. showStarted only closes a sheet matching its expected tag.
  vm.runInContext("openHelpSheet()", app.page);
  await vm.runInContext('showStarted("s1", "hello", "spawn:stale-tag")', app.page);
  assert.equal(app.doc.getElementById("sheet-backdrop")!.hidden, false, "showStarted must not close unrelated Help sheet");
  assert.equal(app.getState().sheetTag, "help");
});

test("UI contracts, shared badge counts, PR formatting, empty messages, and overlap pluralization stay consistent", async () => {
  const g = sampleGraph({
    objects: [
      ...sampleGraph().objects,
      {
        id: "pr-rev-open",
        kind: "pullRequest",
        label: "#50 Open review PR",
        url: "https://github.com/acme/turso/pull/50",
        repository: "acme/turso",
        state: "open",
        authored: false,
        reviewRequested: true,
      },
      {
        id: "pr-rev-merged",
        kind: "pullRequest",
        label: "#51 Merged review PR",
        url: "https://github.com/acme/turso/pull/51",
        repository: "acme/turso",
        state: "merged",
        authored: false,
        reviewRequested: true,
      },
    ],
    edges: [
      ...sampleGraph().edges,
      { from: "object:pr-1", to: "worktree:wt-1", kind: "checkedOutIn", label: "feat/wal", main: true, weight: 8, manual: false },
    ],
  });
  const app = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.startsWith("/api/objects/pr-1")) {
        return { ok: true, status: 200, json: async () => ({ ...g.objects[0], key: "acme/turso#42", title: "#42 Fix WAL race", sessions: [] }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // 1. + Stream uses .rail-subbar-end (no inline style), and workstream overlap badge uses plural().
  vm.runInContext('setRailMode("sessions", { sessionsGrouped: true })', app.page);
  const plusStream = app.doc.querySelector("#rail-subbar .rail-subbar-end")!;
  assert.ok(plusStream, "expected .rail-subbar-end on + Stream button");
  assert.equal(plusStream.getAttribute("style"), null);
  assert.ok(app.doc.getElementById("rail-list")!.textContent.includes("3 overlaps"));

  // 2. Shared counts: merged reviewRequested PR excluded from #count-reviews, wkCommandBadge, and Reviews rail.
  assert.equal(app.doc.getElementById("count-reviews")!.textContent, "1");
  assert.equal(vm.runInContext('wkCommandBadge("sidebar.reviews")', app.page), "1");
  assert.equal(app.doc.getElementById("count-prs")!.textContent, vm.runInContext('wkCommandBadge("sidebar.prs")', app.page));
  vm.runInContext('setRailMode("reviews")', app.page);
  assert.ok(app.doc.getElementById("rail-list")!.textContent.includes("#50 Open review PR"));
  assert.equal(app.doc.getElementById("rail-list")!.textContent.includes("#51 Merged review PR"), false);

  // 3. COMMAND_TITLES has mode.leader, and empty messages for prs/objects are clean.
  assert.equal(vm.runInContext('COMMAND_TITLES["mode.leader"]', app.page), "Open leader key menu");
  g.objects = [];
  g.worktrees = [];
  vm.runInContext('setRailMode("prs")', app.page);
  assert.equal(app.doc.getElementById("rail-list")!.textContent, "No pull requests indexed yet.");
  vm.runInContext('setRailMode("objects")', app.page);
  assert.equal(app.doc.getElementById("rail-list")!.textContent.includes("PRs"), false);

  // 4. Focus graph hop/mentions toggles set aria-pressed; PR detail formats reviewDecision & avoids duplicate branch pill.
  g.objects = sampleGraph().objects;
  g.worktrees = sampleGraph().worktrees;
  vm.runInContext('openTarget({ type: "object", id: "pr-1", scope: "live" })', app.page);
  await app.flushMicrotasks();
  const hop1 = app.doc.querySelectorAll("#slot-0 button").find((b) => b.textContent === "1-hop")!;
  const hop2 = app.doc.querySelectorAll("#slot-0 button").find((b) => b.textContent === "2-hop")!;
  const mentions = app.doc.querySelectorAll("#slot-0 button").find((b) => b.textContent.includes("mentions"))!;
  assert.equal(hop1.getAttribute("aria-pressed"), "false");
  assert.equal(hop2.getAttribute("aria-pressed"), "true");
  assert.equal(mentions.getAttribute("aria-pressed"), "false");
  const slotText = app.doc.getElementById("slot-0")!.textContent;
  assert.ok(slotText.includes("changes requested"));
  assert.equal(slotText.includes("changesRequested"), false);
  const wtCard = app.doc.querySelector('#slot-0 .entity-card[data-entity="worktree:wt-1"]')!;
  const branchPills = wtCard.querySelectorAll(".grey-pill").filter((p) => p.textContent === "feat/wal");
  assert.equal(branchPills.length, 1, "worktree card must not duplicate branch pill when edge label equals branch");
});

test("the topbar and the Sessions tile count the same sessions waiting on you, and the topbar leads with it", async () => {
  const base = sampleGraph();
  const g = sampleGraph({
    sessions: [{ ...base.sessions[0], activity: "waitingOnUser" }, base.sessions[1]],
    pendingPermissions: [
      { requestId: "r1", session: "s1", options: [] },
      { requestId: "r2", session: "s2", options: [] },
    ],
  });
  const { doc } = await bootApp({
    hash: "",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  assert.match(doc.getElementById("status")!.textContent, /^2 sessions waiting on you · /);
  const sessionsTile = doc.querySelectorAll("#home-categories .home-tile").find((t) => t.textContent.includes("Sessions"))!;
  assert.equal(sessionsTile.querySelector(".home-tile-hint")!.textContent, "2 waiting on you");
});

test("the inbox count leads with sessions that need you; pull requests to look at are counted apart", async () => {
  const item = (kind: string, n: number, sessionId?: string) => ({
    key: `${kind}:${n}`,
    kind,
    stateDigest: "d",
    title: `${kind} ${n}`,
    targetUri: sessionId ? `session:${sessionId}` : `object:pr-${n}`,
    ...(sessionId ? { sessionId } : { objectId: `pr-${n}` }),
    at: 1_700_000_000_000,
  });
  const g = sampleGraph({
    inbox: [
      item("permission", 1, "s1"),
      item("turnUnread", 2, "s1"),
      item("turnUnread", 3, "s2"),
      item("prAttention", 4),
      item("prAttention", 5),
      item("prAttention", 6),
      item("criticalOverlap", 7),
    ],
  });
  const { doc } = await bootApp({
    hash: "",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  // Two sessions (s1 counted once) and the overlap need you; three PRs are apart.
  const badge = doc.getElementById("count-inbox")!;
  assert.equal(badge.textContent, "3");
  assert.equal((badge as unknown as { title: string }).title, "2 sessions need you · 1 other item · 3 pull requests to look at");
  const tile = doc.querySelectorAll("#home-categories .home-tile").find((t) => t.textContent.includes("Needs you"))!;
  assert.equal(tile.querySelector(".home-tile-count")!.textContent, "3");
  assert.equal(tile.querySelector(".home-tile-hint")!.textContent, "and 3 pull requests");

  // With only pull requests left, nothing is shown as needing you.
  g.inbox = g.inbox.filter((i: { kind: string }) => i.kind === "prAttention");
  g.version += 1;
  const app = await bootApp({
    hash: "",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  const quiet = app.doc.getElementById("count-inbox")!;
  assert.equal(quiet.textContent, "3");
  assert.equal(quiet.classList.contains("has-warn"), false);
  const quietTile = app.doc.querySelectorAll("#home-categories .home-tile").find((t) => t.textContent.includes("Needs you"))!;
  assert.equal(quietTile.querySelector(".home-tile-count")!.textContent, "0");
  assert.equal(quietTile.querySelector(".home-tile-hint")!.textContent, "3 pull requests");
});

test("failed sessions say why on their rows and in the topbar, count as needing you, and R asks once to try again", async () => {
  const base = sampleGraph();
  const failure = { provider: "acme-ai", model: "big-1", status: 429, message: "Resource has been exhausted", at: 1_700_000_000_000 };
  const reason = "Failed: 429 Resource has been exhausted (acme-ai/big-1)";
  const failed = { ...base.sessions[0], activity: "failed", failure, reason, stateDigest: "Failed:e1" };
  const g = sampleGraph({
    sessions: [failed, { ...base.sessions[1], activity: "failed", failure, reason, stateDigest: "Failed:e2" }],
    stalls: [{ provider: "acme-ai", status: 429, message: "Resource has been exhausted", sessions: ["s1", "s2"], since: 1_700_000_000_000 }],
    inbox: [
      {
        key: "session:s2",
        kind: "turnFailed",
        stateDigest: "Failed:e2",
        title: base.sessions[1].title,
        detail: reason,
        targetUri: "session:s2",
        sessionId: "s2",
        at: 1_700_000_000_000,
      },
    ],
  });
  const prompts: Array<Record<string, unknown>> = [];
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "sessionPrompt") prompts.push(body);
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
    },
  });

  assert.match(app.doc.getElementById("status")!.textContent, /2 sessions failed on acme-ai 429/);
  assert.equal(app.doc.getElementById("count-inbox")!.textContent, "1");
  vm.runInContext('setRailMode("sessions")', app.page);
  const row = app.doc.querySelector(".rail-reason")!;
  assert.equal(row.textContent, reason);
  assert.equal(row.classList.contains("is-failed"), true);

  vm.runInContext('executeCommand("session.retry")', app.page);
  await app.flushMicrotasks();
  vm.runInContext('executeCommand("session.retry")', app.page);
  await app.flushMicrotasks();
  assert.equal(prompts.length, 2);
  assert.equal(prompts[0].session, "s1");
  assert.equal(prompts[0].text, "Your last request failed (429 Resource has been exhausted). Please try again.");
  // The session still shows the failure until the daemon reads the message,
  // so R pressed again sends the same message, which the session takes once.
  assert.equal(prompts[1].id, prompts[0].id);

  // In the inbox, R asks the failed session at point, not the one on show.
  vm.runInContext('setRailMode("inbox")', app.page);
  vm.runInContext('executeCommand("session.retry")', app.page);
  await app.flushMicrotasks();
  assert.equal(prompts.length, 3);
  assert.equal(prompts[2].session, "s2");
});

test("a web notification shows each alert the daemon listed after the last graph the page saw", async () => {
  const shown: Array<{ title: string; body: string; tag: string; note: { onclick: (() => void) | null } }> = [];
  class FakeNotification {
    static permission = "granted";
    static requestPermission = async () => "granted";
    onclick: (() => void) | null = null;
    constructor(title: string, opts: { body: string; tag: string }) {
      shown.push({ title, ...opts, note: this });
    }
    close() {}
  }
  const store = new Map<string, string>();
  const localStorage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) };
  const alert = (key: string, session: string, at: number) => ({ key, session, kind: "question", title: `Session ${session}`, detail: `asks ${key}`, at });
  let g: Record<string, unknown> = sampleGraph({ generatedAt: 1000, alerts: [alert("a", "s1", 900)] });
  const app = await bootApp({
    hash: "",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => sampleGraph({ sessions: [], objects: [] }) };
      return { ok: true, status: 200, json: async () => ({}) };
    },
    extra: { Notification: FakeNotification, localStorage, navigator: { userAgent: "Mozilla/5.0" } },
  });
  const events = app.eventSources[0];
  const publish = async (version: number, generatedAt: number, alerts?: unknown[]) => {
    g = { ...g, version, generatedAt, alerts };
    events.emit("version", String(version));
    await app.flushMicrotasks();
  };
  const tags = () => shown.map((s) => s.tag);
  events.emit("open");
  await app.flushMicrotasks();
  assert.deepEqual(tags(), [], "what is listed when the page loads is not new");

  await publish(2, 2000, [alert("a", "s1", 900), alert("b", "s2", 1500)]);
  assert.deepEqual(shown.map((s) => [s.tag, s.title, s.body]), [["b", "Session s2", "asks b"]]);

  // An alert that drops out and comes back keeps its time, so it stays quiet.
  await publish(3, 3000, [alert("b", "s2", 1500)]);
  await publish(4, 4000, [alert("a", "s1", 900), alert("b", "s2", 1500)]);
  assert.deepEqual(tags(), ["b"]);

  // Across a lost connection and a daemon restart, what arose in between shows; nothing replays.
  events.emit("error");
  g = { ...g, version: 1, generatedAt: 5000, alerts: [alert("b", "s2", 1500), alert("c", "s2", 4500)] };
  events.emit("open");
  await app.flushMicrotasks();
  assert.deepEqual(tags(), ["b", "c"]);

  // Clicking a notification opens its session.
  shown[0].note.onclick?.();
  assert.equal(vm.runInContext("state.slot.target?.id", app.page), "s2");

  // The session on screen in a focused window gets none; another session does.
  (app.doc as unknown as { hasFocus: () => boolean }).hasFocus = () => true;
  await publish(2, 6000, [alert("d", "s2", 5500), alert("e", "s1", 5600)]);
  assert.deepEqual(tags(), ["b", "c", "e"]);

  // A graph without alerts (an older daemon) still moves the mark: after an upgrade,
  // reasons that stood before it stay quiet.
  await publish(3, 7000);
  await publish(4, 8000, [alert("f", "s1", 6500)]);
  assert.deepEqual(tags(), ["b", "c", "e"]);

  // Turned off, nothing shows.
  localStorage.setItem("switchboard.notifications", "off");
  await publish(5, 9000, [alert("g", "s1", 8500)]);
  assert.deepEqual(tags(), ["b", "c", "e"]);
});

test("inside the Switchboard app the page leaves notifications to the app", async () => {
  let made = 0;
  class FakeNotification {
    static permission = "granted";
    constructor() {
      made += 1;
    }
  }
  let g: Record<string, unknown> = sampleGraph({ generatedAt: 1000, alerts: [] });
  const app = await bootApp({
    hash: "",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => sampleGraph({ sessions: [], objects: [] }) };
      return { ok: true, status: 200, json: async () => ({}) };
    },
    extra: { Notification: FakeNotification, navigator: { userAgent: "Mozilla/5.0 SwitchboardDesktop/0.3.0" } },
  });
  g = { ...g, version: 2, generatedAt: 2000, alerts: [{ key: "a", session: "s1", kind: "failed", title: "t", detail: "d", at: 1500 }] };
  app.eventSources[0].emit("version", "2");
  await app.flushMicrotasks();
  assert.equal(made, 0);
});

test("openSheet resets #sheet-modal scrollTop and focuses with preventScroll so long sheets open at the top", async () => {
  const { doc, page } = await bootApp();
  const sheetModal = doc.getElementById("sheet-modal")!;
  const sheetBackdrop = doc.getElementById("sheet-backdrop")!;

  // Simulate a tall Help sheet where the only focusable Done button is below the fold,
  // and a stale scroll offset from a previously scrolled sheet.
  sheetModal.scrollHeight = 900;
  sheetModal.clientHeight = 400;
  sheetModal.scrollTop = 240;
  sheetBackdrop.scrollTop = 0;

  vm.runInContext("openHelpSheet()", page);

  assert.equal(sheetModal.scrollTop, 0, "opening Help sheet must keep #sheet-modal scrolled to the top");
  assert.equal(doc.getElementById("sheet-title")?.textContent?.startsWith("Keyboard Shortcuts"), true);
  assert.ok(sheetModal.contains(doc.activeElement), "Help sheet must move focus inside #sheet-modal");
  assert.equal(
    doc.activeElement.lastFocusOptions?.preventScroll,
    true,
    "initial focus inside #sheet-modal must pass { preventScroll: true }",
  );

  // A sheet with no focusable controls focuses #sheet-modal itself with preventScroll and resets scrollTop.
  sheetModal.scrollTop = 180;
  sheetBackdrop.scrollTop = 0;
  vm.runInContext('openSheet([el("h3", {}, "Read-only notice"), el("p", {}, "Details")])', page);
  assert.equal(doc.activeElement, sheetModal);
  assert.equal(sheetModal.getAttribute("tabindex"), "-1");
  assert.equal(sheetModal.scrollTop, 0);
  assert.equal(sheetBackdrop.scrollTop, 0);
  assert.equal(sheetModal.lastFocusOptions?.preventScroll, true);
});

test("home opens with the caret in the finder; typing ranks, Enter opens the top hit, Esc steps back", async () => {
  const { doc, getState, fireKey } = await bootApp({ hash: "" });
  assert.equal(doc.getElementById("home")!.hidden, false);
  assert.equal(doc.getElementById("layout")!.hidden, true);
  const input = doc.getElementById("home-find")!;
  assert.equal(doc.activeElement, input, "the caret starts in the finder");

  // A category narrows the finder to its own.
  const tiles = doc.querySelectorAll("#home-categories .home-tile");
  const sessionsTile = tiles.find((tile) => tile.textContent.includes("Sessions"))!;
  sessionsTile.click();
  assert.match(doc.getElementById("home-scopes")!.textContent, /Sessions/);
  assert.match(doc.getElementById("home-card")!.textContent, /session/);
  // Backspace on an empty box leaves the category.
  fireKey(input, "Backspace");
  assert.equal(getState().home.scopes.length, 0);

  input.value = "wal race";
  input.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  const card = doc.getElementById("home-card")!;
  assert.equal(card.hidden, false);
  assert.match(card.textContent, /Fix WAL race/);
  // The session on the PR's branch is lifted by the PR, though its title does not match.
  assert.match(doc.getElementById("home-results")!.textContent, /Primary session/);

  fireKey(input, "Escape");
  assert.equal(input.value, "", "the first Esc clears what is typed");
  assert.equal(getState().view, "home");

  input.value = "wal race";
  input.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  fireKey(input, "Enter");
  assert.equal(getState().view, "workspace");
  assert.deepEqual({ ...getState().slot.target }, { type: "object", id: "pr-1", scope: "live" });
  assert.equal(doc.getElementById("home")!.hidden, true);
});

test("text cut short by an ellipsis shows in full on hover, without replacing a title of its own", async () => {
  const { doc } = await bootApp();
  const title = doc.querySelector("#rail-list .rail-title")!;
  title.scrollWidth = 300;
  title.clientWidth = 120;
  title.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  assert.equal(title.getAttribute("title"), title.textContent);

  // Once it fits again, the tooltip would only repeat it.
  title.scrollWidth = 120;
  title.scrollHeight = title.clientHeight;
  title.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  assert.equal(title.getAttribute("title"), null);

  const pill = doc.querySelectorAll("#rail-list .grey-pill").find((p) => p.getAttribute("title")?.startsWith("Harness: "))!;
  const own = pill.getAttribute("title");
  pill.scrollWidth = 300;
  pill.clientWidth = 40;
  pill.dispatchEvent(new FakeEvent("mouseover", { bubbles: true }));
  assert.equal(pill.getAttribute("title"), own);
});

test("Watches shows as the selected tab while open, and Done goes back to the tab it came from", async () => {
  const { doc, getState, fireKey } = await bootApp();
  const tab = (mode: string) => doc.querySelector(`.rail-mode-btn[data-rail-mode="${mode}"]`)!;
  assert.equal(tab("watches").hidden, true);
  tab("prs").click();
  const railList = doc.getElementById("rail-list")!;
  fireKey(railList, " ");
  fireKey(railList, "t");
  assert.equal(getState().railMode, "watches");
  assert.equal(tab("watches").hidden, false);
  assert.equal(tab("watches").getAttribute("aria-selected"), "true");
  assert.equal(tab("prs").getAttribute("aria-selected"), "false");

  const done = doc.querySelectorAll("#rail-subbar button").find((b) => b.textContent === "Done")!;
  done.click();
  assert.equal(getState().railMode, "prs");
  assert.equal(tab("watches").hidden, true);
});

test("a session's overlaps button lets the user choose among several overlaps", async () => {
  const base = sampleGraph();
  const g = sampleGraph({
    sessions: [...base.sessions, { ...base.sessions[1], id: "s3", title: "Third session" }],
    overlaps: [
      { id: "ov12", sessions: ["s1", "s2"], severity: "high", details: [{ kind: "sharedPullRequest" }] },
      { id: "ov13", sessions: ["s1", "s3"], severity: "medium", details: [{ kind: "sameBranch", branch: "feat/wal" }] },
    ],
  });
  const { doc, page, getState } = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  getState().slot.tab = "details";
  vm.runInContext("render()", page);
  const button = doc.querySelectorAll("#slot-0 button").find((b) => b.textContent === "⚠ 2 overlaps")!;
  button.click();
  assert.equal(getState().mode, "picker");
  assert.deepEqual(
    getState().pickerItems.map((item: { label: string }) => item.label),
    ["Primary session ↔ Secondary session", "Primary session ↔ Third session"],
  );
  doc.getElementById("picker-opt-1")!.click();
  assert.deepEqual({ ...getState().slot.target }, { type: "overlap", id: "ov13", scope: "live" });
});

test("sessions colliding in one worktree show as one overlap that names who edited each file and mutes as one", async () => {
  const base = sampleGraph();
  const g = sampleGraph({
    sessions: [...base.sessions, { ...base.sessions[1], id: "s3", title: "Third session" }],
    overlaps: [
      {
        id: "wt1",
        sessions: ["s1", "s2", "s3"],
        severity: "high",
        details: [
          {
            kind: "sameWorktree",
            worktree: "/w",
            files: [
              { path: "src/lib.rs", sessions: ["s1", "s3"] },
              { path: "src/main.rs", sessions: ["s2", "s3"] },
            ],
          },
        ],
      },
    ],
  });
  const actions: Array<Record<string, unknown>> = [];
  const { doc, flushMicrotasks } = await bootApp({
    hash: "#overlap=wt1",
    fetchImpl: async (url, init) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url === "/api/actions") {
        actions.push(JSON.parse(String(init?.body ?? "{}")));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  assert.match(doc.getElementById("status")!.textContent, /(^| · )1 overlap( · |$)/);
  const pane = doc.getElementById("slot-0")!;
  assert.equal(pane.querySelector("h2")!.textContent, "Primary session ↔ Secondary session ↔ Third session");
  assert.match(pane.textContent, /3 sessions edited 2 uncommitted files: src\/lib\.rs, src\/main\.rs/);
  const files = pane
    .querySelectorAll(".detail-section")
    .find((section: { textContent: string }) => section.textContent.startsWith("Uncommitted Files"))!
    .querySelectorAll(".rail-row")
    .map((row: { textContent: string }) => row.textContent);
  assert.deepEqual(files, ["src/lib.rsPrimary session, Third session", "src/main.rsSecondary session, Third session"]);

  pane.querySelectorAll("button").find((b: { textContent: string }) => b.textContent === "Mute Overlap")!.click();
  await flushMicrotasks();
  assert.deepEqual(actions, [{ type: "muteOverlap", sessions: ["s1", "s2", "s3"] }]);
});

test("consolidating offers to mute only the exact sessions of an overlap", async () => {
  const base = sampleGraph();
  const g = sampleGraph({
    sessions: [...base.sessions, { ...base.sessions[1], id: "s3", title: "Third session" }],
    overlaps: [
      {
        id: "wt1",
        sessions: ["s1", "s3"],
        severity: "high",
        details: [{ kind: "sameWorktree", worktree: "/w", files: [{ path: "src/lib.rs", sessions: ["s1", "s3"] }] }],
      },
    ],
  });
  const { doc, page } = await bootApp({
    hash: "#overlap=wt1",
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      return { ok: true, status: 200, json: async () => ({}) };
    },
  });
  const pane = doc.getElementById("slot-0")!;
  assert.match(pane.textContent, /Collision reason: both edited src\/lib\.rs \(uncommitted\)/);
  const offersMute = () =>
    doc
      .getElementById("sheet-modal")!
      .querySelectorAll("button")
      .some((b: { textContent: string }) => b.textContent === "3. Mute Intentional Overlap");

  pane.querySelectorAll("button").find((b: { textContent: string }) => b.textContent === "Consolidate…")!.click();
  assert.equal(offersMute(), true);
  vm.runInContext('openConsolidateSheet(["s1", "s2", "s3"])', page);
  assert.equal(offersMute(), false);
});

test("home says why it has nothing to show while the graph cannot load", async () => {
  const { doc } = await bootApp({
    hash: "",
    fetchImpl: async (url) =>
      url === "/api/graph"
        ? { ok: false, status: 500, json: async () => ({}) }
        : { ok: true, status: 200, json: async () => ({}) },
  });
  assert.equal(doc.getElementById("home")!.hidden, false);
  assert.match(doc.getElementById("home-categories")!.textContent, /Could not load graph \(500\)/);
});

test("SPC a t on a worktree previews its repository's tidy plan and Apply posts what is chosen", async () => {
  const entry = (path: string, action: string, extra: Record<string, unknown> = {}) => ({
    path,
    folder: path.replace("/u/", "~/"),
    head: `${action}0000000000000000`,
    statusDigest: `digest-${action}`,
    state: { kind: "x" },
    action,
    reason: `why ${action}`,
    commands: action === "keep" ? [] : [`git -C ${path} worktree prune --expire now`],
    ...extra,
  });
  const plan = {
    repository: "/u/src/turso",
    folder: "~/src/turso",
    trash: "~/.Trash",
    entries: [
      entry("/u/src/turso", "keep"),
      entry("/u/src/turso-done", "trash", { branch: "done", deleteBranch: "done" }),
      entry("/u/src/turso-gone", "prune", { head: undefined, statusDigest: "" }),
      entry("/u/src/turso-wip", "rescue", {
        rescueBranch: "rescue/turso-wip",
        uncommitted: {
          tracked: 2,
          untracked: { files: 1, bytes: 2048, largest: 2048, complete: true },
          ignored: { files: 0, bytes: 0, largest: 0, complete: true },
        },
      }),
    ],
  };
  const posts: Array<Record<string, unknown>> = [];
  const g = sampleGraph();
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/worktrees/wt-1/diff") return { ok: true, status: 200, json: async () => ({ files: [] }) };
      if (url === "/api/worktrees/tidy?worktree=wt-1") return { ok: true, status: 200, json: async () => plan };
      if (url === "/api/worktrees/tidy" && init?.method === "POST") {
        const body = JSON.parse(String(init.body));
        posts.push(body);
        return {
          ok: true,
          status: 200,
          json: async () => ({
            results: [
              {
                path: "/u/src/turso-done",
                outcome: "done",
                trashedTo: "/u/.Trash/turso-done 1",
                metadataTrashedTo: "/u/.Trash/turso-done 1.git-worktree",
                branch: "done",
                head: "trash0000000000000000",
                deletedBranch: true,
              },
              { path: "/u/src/turso-gone", outcome: "skipped", skip: { kind: "gone" }, why: "the repository no longer lists it" },
            ],
          }),
        };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });
  vm.runInContext('openTarget({ type: "worktree", id: "wt-1", scope: "live" })', app.page);
  await app.flushMicrotasks();

  const railList = app.doc.getElementById("rail-list")!;
  app.fireKey(railList, " ");
  app.fireKey(railList, "a");
  app.fireKey(railList, "t");
  await app.flushMicrotasks();

  const row = (path: string) => app.doc.querySelector(`#sheet-modal li[data-path="${path}"]`)!;
  const box = (path: string) => row(path).querySelector("input")!;
  assert.match(app.doc.getElementById("sheet-modal")!.textContent, /Tidy Worktrees of ~\/src\/turso/);
  assert.equal(box("/u/src/turso-done").checked, true, "a clean move to the Trash starts chosen");
  assert.equal(box("/u/src/turso-gone").checked, true, "a missing directory's record starts chosen");
  assert.equal(box("/u/src/turso-wip").checked, false, "a rescue starts unchosen");
  assert.equal(box("/u/src/turso").disabled, true, "what is kept cannot be chosen");
  assert.match(row("/u/src/turso-wip").textContent, /2 changed files · 1 untracked file \(2 KB\)/);
  assert.match(row("/u/src/turso-done").textContent, /worktree prune --expire now/);

  const apply = app.doc.querySelector("#sheet-modal .btn.primary")!;
  assert.equal(apply.textContent, "Apply to 2 worktrees");
  apply.click();
  await app.flushMicrotasks();

  assert.deepEqual(posts, [
    {
      worktree: "/u/src/turso",
      entries: [
        {
          path: "/u/src/turso-done",
          head: "trash0000000000000000",
          statusDigest: "digest-trash",
          action: "trash",
          branch: "done",
          deleteBranch: "done",
          rescueBranch: null,
        },
        {
          path: "/u/src/turso-gone",
          head: null,
          statusDigest: "",
          action: "prune",
          branch: null,
          deleteBranch: null,
          rescueBranch: null,
        },
      ],
    },
  ]);
  assert.match(
    row("/u/src/turso-done").textContent,
    /moved to \/u\/\.Trash\/turso-done 1, its git metadata to \/u\/\.Trash\/turso-done 1\.git-worktree, deleted branch done · was done at trash0000000/,
  );
  assert.match(row("/u/src/turso-gone").textContent, /Skipped: the repository no longer lists it/);
  assert.equal(box("/u/src/turso-done").disabled, true, "what was done cannot be chosen again");
  assert.equal(apply.textContent, "Apply to 1 worktree");
});

/** Unix ms of local time `hour`:50 on the day `daysAgo` days before today. */
function localAt(daysAgo: number, hour: number): number {
  const d = new Date();
  d.setDate(d.getDate() - daysAgo);
  // At :50 the UTC hour holding it starts on the same local day in every
  // time zone, the ones offset by :30 and :45 too.
  d.setHours(hour, 50, 0, 0);
  return d.getTime();
}

function localDayOf(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

/** A graph spend tally: every count, zero unless given. */
function tally(counts: Record<string, number>) {
  return { calls: 0, uncosted: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, costMicros: 0, ...counts };
}

/** A graph spend row of the UTC hour holding `ms`, or of no known hour. */
function spendRow(ms: number | null, provider: string, model: string, counts: Record<string, number>) {
  return { hourStart: ms === null ? null : Math.floor(ms / 3_600_000) * 3_600, provider, model, ...tally(counts) };
}

const HISTORY_DAYS = 7;

/**
 * Open sessions spending across local midnight, one with a transcript not
 * read and one with spend of no known hour; and closed sessions: one that
 * ended on a failed turn, a stale copy of an open one, and one written on
 * the partial day where the history window begins.
 */
function journalFixture() {
  const base = sampleGraph();
  const edge = (object: string, kind: string, evidence?: string) => ({
    object,
    kind,
    ...(evidence ? { evidence } : {}),
    main: false,
    count: 1,
    anchors: [],
    anchorDetails: [],
  });
  const opusToday = spendRow(localAt(0, 0), "anthropic", "claude-opus-5-5", { calls: 2, input: 40, costMicros: 1_250_000 });
  const opusYesterday = spendRow(localAt(1, 23), "anthropic", "claude-opus-5-5", { calls: 1, costMicros: 500_000 });
  const gpt = spendRow(localAt(0, 0), "openai", "gpt-5", { calls: 3, uncosted: 3, input: 900 });
  const haiku = spendRow(null, "anthropic", "claude-haiku", { calls: 1, costMicros: 100_000 });
  const pr = (id: string, label: string) => ({ ...base.objects[0], id, label });
  const primary = {
    ...base.sessions[0],
    workstreamId: "ws-1",
    created: new Date(localAt(1, 22)).toISOString(),
    modified: localAt(0, 1),
    objects: [
      // Changed by the session, and raised to its branch's PR since.
      edge("pr-1", "branch", "acted"),
      // Created by the session, and pinned since.
      edge("pr-2", "pinned", "created"),
      // Only pinned: the session did nothing to it.
      edge("pr-3", "pinned"),
    ],
    spend: {
      total: tally({ calls: 3, input: 40, costMicros: 1_750_000 }),
      rows: [opusYesterday, opusToday],
      unreadTranscripts: 1,
    },
  };
  const secondary = {
    ...base.sessions[1],
    modified: localAt(0, 0),
    spend: { total: tally({ calls: 4, uncosted: 3, input: 900, costMicros: 100_000 }), rows: [haiku, gpt], unreadTranscripts: 0 },
  };
  const live = sampleGraph({
    // Out of order: the Journal lists the last written first.
    sessions: [secondary, primary],
    objects: [base.objects[0], pr("pr-2", "#43 Add WAL test"), pr("pr-3", "#44 Pinned only")],
  });
  const closed = (id: string, title: string, at: number, extra: Record<string, unknown> = {}) => ({
    id,
    harness: "codex",
    controlMode: "readOnly",
    cwd: "/u/src/old",
    folder: "~/src/old",
    repository: "acme/old",
    branch: "fix/old",
    title,
    activity: "closed",
    liveness: "notLive",
    created: new Date(at - 3_600_000).toISOString(),
    modified: at,
    unread: false,
    objects: [],
    related: [],
    ...extra,
  });
  const windowEdge = Date.now() - HISTORY_DAYS * 86_400_000;
  const history = sampleGraph({
    workstreams: [],
    sessions: [
      closed("h1", "Closed session", localAt(3, 12), {
        failure: { status: 429, message: "Rate limited" },
        objects: [edge("iss-9", "acted", "acted")],
        spend: {
          total: tally({ calls: 1, costMicros: 200_000 }),
          rows: [spendRow(localAt(3, 12), "openai", "gpt-5", { calls: 1, costMicros: 200_000 })],
          unreadTranscripts: 0,
        },
      }),
      // A closed copy of a session that is open now.
      closed("s2", "Stale copy", localAt(2, 12)),
      // Written within the window, on the day it begins part-way through.
      closed("h2", "Too old", windowEdge + 1, {
        created: new Date(windowEdge + 1).toISOString(),
        spend: {
          total: tally({ calls: 1, costMicros: 300_000 }),
          rows: [spendRow(windowEdge + 1, "openai", "gpt-5", { calls: 1, costMicros: 300_000 })],
          unreadTranscripts: 0,
        },
      }),
    ],
    objects: [
      {
        id: "iss-9",
        kind: "issue",
        label: "#9 Old bug",
        url: "https://github.com/acme/old/issues/9",
        repository: "acme/old",
        state: "closed",
      },
    ],
  });
  return { live, history };
}

type Reply = { ok: boolean; status: number; json: () => Promise<unknown> };

async function bootJournal(historyReply?: () => Promise<Reply>, graph?: () => unknown) {
  const { live, history } = journalFixture();
  return bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph?.() ?? live };
      if (url === "/api/history") return historyReply ? historyReply() : { ok: true, status: 200, json: async () => history };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      return { ok: false, status: 404, json: async () => ({ error: "not found" }) };
    },
  });
}

function pressJournal(app: { doc: FakeDocument; fireKey: (target: FakeNode, key: string) => FakeEvent }) {
  const railList = app.doc.getElementById("rail-list")!;
  for (const key of [" ", "v", "j"]) app.fireKey(railList, key);
}

test("the Journal lists each whole local day's sessions, what they changed or created, and spend by model and workstream", async () => {
  const app = await bootJournal();
  pressJournal(app);
  await app.flushMicrotasks();
  const view = app.doc.getElementById("journal-view")!;
  assert.equal(view.hidden, false);
  assert.equal(app.doc.getElementById("slots")!.hidden, true);

  const days = view.querySelectorAll(".journal-day");
  const [today, yesterday, older] = [0, 1, 3].map((n) => localDayOf(localAt(n, 12)));
  // Spend either side of local midnight lands on two days. The stale copy
  // of an open session and the partial first day of the window are left out.
  assert.deepEqual(days.map((d) => d.dataset.date), [today, yesterday, older]);

  const rows = (day: FakeElement) => day.querySelectorAll(".journal-row").map((r) => r.querySelector(".journal-title")!.textContent);
  assert.deepEqual(rows(days[0]), ["Primary session", "#42 Fix WAL race", "#43 Add WAL test", "Secondary session"]);
  assert.deepEqual(rows(days[1]), ["Primary session", "#42 Fix WAL race", "#43 Add WAL test"]);
  assert.deepEqual(rows(days[2]), ["Closed session", "#9 Old bug"]);
  const tags = days[0].querySelectorAll(".journal-object .tag").map((t) => t.textContent);
  assert.deepEqual(tags, ["changed", "created"]);
  const closed = days[2].querySelector(".journal-session")!;
  assert.match(closed.textContent, /codex · acme\/old · fix\/old/);
  assert.equal(closed.querySelector(".badge")!.textContent, "closed, failed");

  const spend = (day: FakeElement) =>
    day.querySelectorAll(".journal-spend-list").map((list) => {
      const dts = list.querySelectorAll("dt").map((n) => n.textContent);
      const dds = list.querySelectorAll("dd").map((n) => n.textContent);
      return [list.querySelector("h4")!.textContent, dts.map((dt, i) => [dt, dds[i]])];
    });
  const head = (day: FakeElement) => day.querySelector(".journal-day-head .journal-cost")!;
  // What the cost leaves out is counted beside it, never folded into it.
  assert.equal(head(days[0]).textContent, "$1.35 + 3 uncosted calls + 1 transcript not read");
  assert.ok(head(days[0]).classList.contains("is-partial"));
  assert.deepEqual(spend(days[0]), [
    [
      "By model",
      [
        ["anthropic / claude-opus-5-5", "$1.25"],
        // Spend of no known hour counts on the day the transcript was last written.
        ["anthropic / claude-haiku", "$0.10"],
        ["openai / gpt-5", "3 uncosted calls"],
      ],
    ],
    ["By workstream", [["WAL Core", "$1.25 + 1 transcript not read"], ["No workstream", "$0.10 + 3 uncosted calls"]]],
  ]);
  assert.equal(head(days[1]).textContent, "$0.50 + 1 transcript not read");
  assert.equal(head(days[2]).textContent, "$0.20");
  assert.ok(!head(days[2]).classList.contains("is-partial"));
  assert.deepEqual(spend(days[2]), [
    ["By model", [["openai / gpt-5", "$0.20"]]],
    ["By workstream", [["No workstream", "$0.20"]]],
  ]);
});

test("Enter on a Journal row opens its session, PR or closed session's issue", async () => {
  const app = await bootJournal();
  const state = app.getState();
  const railList = app.doc.getElementById("rail-list")!;
  pressJournal(app);
  await app.flushMicrotasks();
  app.fireKey(railList, "Enter");
  assert.equal(state.view, "workspace");
  assert.deepEqual({ ...state.slot.target }, { type: "session", id: "s1", scope: "live" });

  pressJournal(app);
  app.fireKey(railList, "j");
  app.fireKey(railList, "Enter");
  assert.deepEqual({ ...state.slot.target }, { type: "object", id: "pr-1", scope: "live" });

  pressJournal(app);
  app.fireKey(railList, "G");
  const point = app.doc.querySelector("#journal-view .journal-row.is-point")!;
  assert.equal(point.querySelector(".journal-title")!.textContent, "#9 Old bug");
  assert.equal(app.doc.querySelectorAll("#journal-view .journal-row.is-point").length, 1);
  app.fireKey(railList, "Enter");
  assert.deepEqual({ ...state.slot.target }, { type: "object", id: "iss-9", scope: "history" });
});

test("the Journal says why closed sessions could not be loaded, and keeps an older copy", async () => {
  const note = (app: { doc: FakeDocument }) => app.doc.querySelector("#journal-view .journal-note")!.textContent;
  const refused = await bootJournal(async () => ({ ok: false, status: 503, json: async () => ({ error: "history is rebuilding" }) }));
  pressJournal(refused);
  await refused.flushMicrotasks();
  assert.equal(note(refused), "Closed sessions could not be loaded: history is rebuilding. Only open sessions are listed.");
  const days = refused.doc.querySelectorAll("#journal-view .journal-day");
  assert.deepEqual(days.map((d) => d.dataset.date), [localDayOf(localAt(0, 12)), localDayOf(localAt(1, 12))]);

  const unanswered = await bootJournal(async () => {
    throw new TypeError("Failed to fetch");
  });
  pressJournal(unanswered);
  await unanswered.flushMicrotasks();
  assert.equal(note(unanswered), "Closed sessions could not be loaded: the daemon did not answer. Only open sessions are listed.");

  // Loaded once, then refreshing fails: the copy stays, with when it was taken.
  const { history } = journalFixture();
  let up = true;
  const graph = sampleGraph({ ...journalFixture().live, historyDigest: "d1" });
  let shownGraph: unknown = graph;
  const flaky = await bootJournal(
    async () => (up ? { ok: true, status: 200, json: async () => ({ ...history, historyDigest: "d1" }) } : { ok: false, status: 500, json: async () => ({}) }),
    () => shownGraph,
  );
  pressJournal(flaky);
  await flaky.flushMicrotasks();
  assert.match(note(flaky), /^Open sessions, and those closed in the last 7 days\.$/);
  up = false;
  shownGraph = { ...graph, version: 2, historyDigest: "d2" };
  flaky.eventSources[0].emit("version", "2");
  await flaky.flushMicrotasks();
  assert.match(note(flaky), /^Closed sessions as of \d.*; refreshing failed: the daemon answered 500\.$/);
  assert.ok(flaky.doc.querySelectorAll("#journal-view .journal-title").some((t) => t.textContent === "Closed session"));
});

test("the Journal loads closed sessions again when the graph's history changes, even mid-load", async () => {
  const { live, history } = journalFixture();
  const pending: Array<(reply: Reply) => void> = [];
  let shownGraph: unknown = { ...live, historyDigest: "d1" };
  const app = await bootJournal(() => {
    const { promise, resolve } = Promise.withResolvers<Reply>();
    pending.push(resolve);
    return promise;
  }, () => shownGraph);
  const historyCalls = () => app.fetchCalls.filter((c) => c.url === "/api/history").length;
  pressJournal(app);
  await app.flushMicrotasks();
  assert.equal(historyCalls(), 1);

  // A session closes while the first load is under way.
  shownGraph = { ...live, version: 2, historyDigest: "d2" };
  app.eventSources[0].emit("version", "2");
  await app.flushMicrotasks();
  assert.equal(historyCalls(), 1, "one load at a time");
  pending[0]({ ok: true, status: 200, json: async () => ({ ...history, historyDigest: "d1" }) });
  await app.flushMicrotasks();
  assert.equal(historyCalls(), 2, "the load asked for meanwhile follows");

  const justClosed = { ...history.sessions[0], id: "h4", title: "Just closed", modified: localAt(0, 0) };
  pending[1]({ ok: true, status: 200, json: async () => ({ ...history, sessions: [...history.sessions, justClosed], historyDigest: "d2" }) });
  await app.flushMicrotasks();
  const titles = app.doc.querySelectorAll("#journal-view .journal-title").map((t) => t.textContent);
  assert.ok(titles.includes("Just closed"));

  // The history held is the graph's: a new graph with the same window loads nothing.
  shownGraph = { ...live, version: 3, historyDigest: "d2" };
  app.eventSources[0].emit("version", "3");
  await app.flushMicrotasks();
  assert.equal(historyCalls(), 2);
});

test("the Journal says day boundaries are approximate where the time zone is a part of an hour off UTC", async () => {
  const zone = process.env.TZ;
  const hoursNote = async (tz: string) => {
    process.env.TZ = tz;
    const app = await bootJournal();
    pressJournal(app);
    await app.flushMicrotasks();
    return app.doc.querySelector("#journal-view .journal-hours")?.textContent ?? null;
  };
  try {
    assert.match((await hoursNote("Asia/Kathmandu"))!, /approximate to the hour/);
    assert.equal(await hoursNote("Europe/Berlin"), null);
  } finally {
    if (zone === undefined) delete process.env.TZ;
    else process.env.TZ = zone;
  }
});

test("a session's Details tab shows what it spent, flagging what the cost leaves out", async () => {
  const app = await bootJournal();
  const spendOf = (id: string) => {
    vm.runInContext(`openTarget({ type: "session", id: ${JSON.stringify(id)}, scope: "live" })`, app.page);
    vm.runInContext('showSlotTab("details")', app.page);
    const dt = app.doc.querySelectorAll("#slot-0 dl.kv dt").find((n) => n.textContent === "Spend")!;
    const pairs = dt.parentElement!.children;
    return pairs[pairs.indexOf(dt) + 1];
  };
  const uncosted = spendOf("s2");
  assert.equal(uncosted.textContent, "$0.10 + 3 uncosted calls");
  assert.ok(uncosted.classList.contains("is-partial"));
  assert.match(uncosted.getAttribute("title")!, /4 model calls: 900 input tokens\nThe cost leaves out 3 calls/);
  const unread = spendOf("s1");
  assert.equal(unread.textContent, "$1.75 + 1 transcript not read");
  assert.match(unread.getAttribute("title")!, /1 transcript of the session or its subagents could not be read/);
});

test("a rail row marks a cost that leaves calls out with ≥", async () => {
  const base = sampleGraph();
  const at = (id: string, title: string, spend: Record<string, unknown>) => ({ ...base.sessions[1], id, title, spend });
  const g = sampleGraph({
    sessions: [
      at("whole", "Whole", { total: tally({ calls: 1, costMicros: 1_200_000 }), rows: [], unreadTranscripts: 0 }),
      at("uncosted", "Uncosted", { total: tally({ calls: 2, uncosted: 1, costMicros: 1_200_000 }), rows: [], unreadTranscripts: 0 }),
      at("unread", "Unread", { total: tally({ calls: 1, costMicros: 1_200_000 }), rows: [], unreadTranscripts: 2 }),
    ],
  });
  const { doc } = await bootApp({
    fetchImpl: async (url) => {
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });
  const cost = (title: string) => {
    const row = doc.querySelectorAll("#rail-list .rail-item").find((r) => r.querySelector(".rail-title")?.textContent === title)!;
    return row.querySelector(".rail-sub")!.textContent.split(" · ").find((bit) => bit.includes("$"));
  };
  assert.equal(cost("Whole"), "$1.20");
  assert.equal(cost("Uncosted"), "≥$1.20");
  assert.equal(cost("Unread"), "≥$1.20");
});
