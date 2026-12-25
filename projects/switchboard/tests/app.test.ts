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
      mk("button", { type: "button", id: "btn-view-projects", class: "tool-btn", "aria-pressed": "false" }, "Projects"),
      mk("button", { type: "button", id: "btn-view-workspace", class: "tool-btn", "aria-pressed": "true" }, "Workspace"),
      mk("button", { type: "button", id: "btn-view-topology", class: "tool-btn", "aria-pressed": "false" }, "Graph"),
      mk("button", { type: "button", id: "btn-picker", class: "tool-btn" }, "Jump"),
      mk("button", { type: "button", id: "btn-orchestrator", class: "tool-btn" }, "Orchestrator"),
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
          mk("select", { id: "strength" }, mk("option", { value: "viewed", selected: true }, "+ viewed")),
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
    mk(
      "main",
      { id: "projects-view", hidden: true },
      mk(
        "div",
        { id: "projects-grid-view", class: "projects-shell" },
        mk(
          "div",
          { class: "projects-head" },
          mk(
            "div",
            { class: "projects-head-title" },
            mk("h2", {}, "Projects"),
            mk("span", { id: "projects-meta", class: "projects-meta" }),
            mk("span", { id: "projects-pending-pill", class: "badge", hidden: true }),
          ),
          mk(
            "div",
            { class: "projects-head-controls" },
            mk("div", { id: "projects-filter-bar", class: "projects-filter-bar" }),
            mk("button", { type: "button", id: "btn-projects-refresh", class: "btn" }, "Recompile"),
          ),
        ),
        mk("div", { id: "projects-phase-bar", class: "projects-phase-bar", role: "tablist" }),
        mk("section", { id: "projects-catchup", class: "projects-catchup", hidden: true }),
        mk("div", { id: "projects-grid-body" }),
      ),
      mk("div", { id: "projects-dash-view", class: "projects-shell", hidden: true }),
    ),
    mk("main", { id: "layout" }, rail, stage),
    mk("aside", { id: "hover-card", role: "dialog", hidden: true }),
    mk("aside", { id: "which-key", role: "dialog", hidden: true }),
    mk("aside", { id: "orchestrator-dock", class: "orch-dock", "data-orch-mode": "bar", role: "dialog", hidden: true }),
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
    projectsPending: false,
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
  const clipboardWrites: string[] = [];
  const ctx: Record<string, unknown> = {
    document: doc,
    window: undefined as unknown,
    navigator: {
      clipboard: {
        writeText: async (text: string) => {
          clipboardWrites.push(text);
        },
      },
    },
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
    "diagram.js",
    "project-map.js",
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
    clipboardWrites,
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
    `state.graph.overlaps = [{ sessions: ["s1", "s2"], severity: "high", details: [] }];
     targetLabel({ type: "overlap", id: "s1:s2", scope: "live" })`,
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
  assert.match(statusEl.textContent, /Pasted into the terminal composer/);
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
      { sessions: ["s1", "s2"], severity: "high", details: [{ kind: "sharedPullRequest" }] },
      { sessions: ["s1", "s3"], severity: "low", details: [{ kind: "sameBranch", branch: "feat/wal" }] },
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
  assert.deepEqual({ ...getState().slot.target }, { type: "overlap", id: "s1:s3", scope: "live" });
});

test("home says why it has nothing to show while the graph cannot load", async () => {
  const { doc, fireKey } = await bootApp({
    hash: "",
    fetchImpl: async (url) =>
      url === "/api/graph"
        ? { ok: false, status: 500, json: async () => ({}) }
        : { ok: true, status: 200, json: async () => ({}) },
  });
  assert.equal(doc.getElementById("home")!.hidden, false);
  assert.match(doc.getElementById("home-categories")!.textContent, /Could not load graph \(500\)/);
  // Pressing Esc after typing while offline must clear text cleanly without crashing.
  const input = doc.getElementById("home-find")!;
  input.value = "offline search";
  fireKey(input, "Escape");
  assert.equal(input.value, "");
});

test("composer preserves mid-flight edits on send, guards warm status, resets insert on readOnly, and reuses turn DOM nodes", async () => {
  let releaseSend!: () => void;
  let releaseWarm!: () => void;
  let convFetch = 0;
  const g = sampleGraph();
  g.sessions[0].controlMode = "resumableViaAcp";
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) {
        convFetch += 1;
        const turns =
          convFetch === 1
            ? [{ id: "t1", role: "user", text: "first turn" }]
            : [
                { id: "t1", role: "user", text: "first turn" },
                { id: "t2", role: "user", text: "second turn" },
              ];
        return { ok: true, status: 200, json: async () => ({ turns, earlier: null }) };
      }
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "acpResume") {
          await new Promise<void>((r) => {
            releaseWarm = r;
          });
          return { ok: true, status: 200, json: async () => ({ ok: true }) };
        }
        if (body.type === "sessionPrompt") {
          await new Promise<void>((r) => {
            releaseSend = r;
          });
          return { ok: true, status: 200, json: async () => ({ ok: true }) };
        }
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // 1. Keyed turn reconciliation reuses unchanged turn DOM nodes across transcript appends.
  const firstTurnBefore = app.doc.querySelector("#slot-0 > .slot-body .turn.user")!;
  assert.ok(firstTurnBefore);
  g.sessions[0].modified += 5000;
  vm.runInContext("render()", app.page);
  await app.flushMicrotasks();
  const turnsAfter = app.doc.querySelectorAll("#slot-0 > .slot-body .turn.user");
  assert.equal(turnsAfter.length, 2);
  assert.ok(turnsAfter[0] === firstTurnBefore, "unchanged earlier turn DOM node must be reused");

  // 2. Warm finishing after Send began must not clobber Sending…, and newer draft typed mid-send survives.
  const form = app.doc.querySelector("#slot-0 > .composer")!;
  const ta = form.querySelector("textarea")!;
  const statusEl = form.querySelector(".composer-status")!;
  ta.focus();
  assert.equal(statusEl.textContent, "Connecting ACP…");
  ta.value = "first prompt";
  form.requestSubmit();
  assert.equal(statusEl.textContent, "Sending…");
  releaseWarm();
  await app.flushMicrotasks();
  assert.equal(statusEl.textContent, "Sending…", "late ACP warm must not overwrite Sending… status");

  ta.value = "follow-up already being typed";
  ta.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  releaseSend();
  await app.flushMicrotasks();
  assert.equal(ta.value, "follow-up already being typed", "newer draft typed while sending must not be wiped");

  // 3. Switching a focused session to readOnly blurs before disabling and exits insert mode.
  ta.focus();
  assert.equal(app.getState().mode, "insert");
  g.sessions[0].controlMode = "readOnly";
  vm.runInContext("render()", app.page);
  assert.equal(ta.disabled, true);
  assert.equal(app.getState().mode, "normal");
});

test("review verdict retries keep idempotency id, advance cursor durably, expose note buttons, and emit info notices", async () => {
  const seenIds: string[] = [];
  let verdictAttempt = 0;
  const g = sampleGraph();
  const makeReview = () => ({
    state: "ready",
    scope: { basis: "sessionStart", branch: "feat/wal", head: "abcdef1", worktree: "/repo" },
    plan: { range: { kind: "session" }, pass: { kind: "full" }, files: [], dirs: [], only: [], exclude: [] },
    files: [
      {
        path: "src/lib.rs",
        owner: { kind: "session", session: "s1" },
        blocks: [
          { hash: "h1", startLine: 0, endLine: 4, kind: "function", change: "modified", text: "fn a() {}", said: null },
          { hash: "h2", startLine: 10, endLine: 14, kind: "function", change: "modified", text: "fn b() {}", said: null },
        ],
      },
    ],
  });
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.includes("/review")) return { ok: true, status: 200, json: async () => makeReview() };
      if (url.includes("/leverage")) return { ok: true, status: 200, json: async () => ({ state: "unread", models: [] }) };
      if (url === "/api/actions") {
        const body = JSON.parse(String(init?.body ?? "{}"));
        if (body.type === "reviewMark") {
          verdictAttempt += 1;
          seenIds.push(body.id);
          if (verdictAttempt === 1) {
            throw new Error("offline");
          }
          return { ok: true, status: 200, json: async () => ({ ok: true, feedback: { state: "none" } }) };
        }
        if (body.type === "leverageRead") {
          return { ok: true, status: 200, json: async () => ({ ok: true, asked: "reading" }) };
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
  noteInput.value = "needs bounds check";
  noteInput.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  const submitBtn = app.doc.querySelectorAll(".review-note button").find((b) => b.textContent === "Comment")!;
  assert.ok(submitBtn, "review note form must expose explicit submit button");

  // First attempt fails (unreachable); retry reuses exact same idempotency UUID and advances cursor with moved=true.
  submitBtn.click();
  await app.flushMicrotasks();
  assert.equal(seenIds.length, 1);
  app.doc.querySelectorAll(".review-note button").find((b) => b.textContent === "Comment")!.click();
  await app.flushMicrotasks();
  assert.equal(seenIds.length, 2);
  assert.equal(seenIds[0], seenIds[1], "retry of same review note must keep stable idempotency id");
  assert.equal(vm.runInContext("paneReview.moved", app.page), true, "advancing after verdict must set moved=true");

  // Benign leverageRead response ("reading") emits info notice, not error alert.
  await vm.runInContext('askLeverageReading({ type: "session", id: "s1", scope: "live" }, false)', app.page);
  const noticeItem = app.doc.querySelector("#notice .notice-item")!;
  assert.ok(noticeItem && noticeItem.textContent.includes("Model review is already running"));
  assert.equal(noticeItem.classList.contains("is-error"), false);
  assert.equal(noticeItem.getAttribute("role"), "status");
});

test("rail navigation updates point in place, inbox/history/link/lease/cards handle keyboard and scope contracts", async () => {
  const actions: Array<Record<string, unknown>> = [];
  const g = sampleGraph({
    leaseError: "tmux socket missing",
    inbox: [
      {
        key: "session:s1",
        kind: "agentWaiting",
        severity: "medium",
        title: "Primary waiting",
        detail: "needs reply",
        targetUri: "session:s1",
        sessionId: "s1",
        stateDigest: "d1",
      },
    ],
  });
  const historyData = {
    sessions: [
      {
        ...g.sessions[0],
        id: "h1",
        title: "Archived session",
        controlMode: "readOnly",
      },
    ],
    objects: [],
    edges: [],
  };
  const app = await bootApp({
    fetchImpl: async (url, init) => {
      if (url === "/api/config") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            bindings: { preset: "ijkl", normal: {}, leader: {} },
          }),
        };
      }
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => g };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => historyData };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/actions") {
        actions.push(JSON.parse(String(init?.body ?? "{}")));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // 1. Dismissing a lease error notice keeps it dismissed across unchanged graph renders.
  const leaseClose = app.doc.querySelector('#notice [data-notice="lease"] .notice-close')!;
  assert.ok(leaseClose);
  leaseClose.click();
  assert.equal(app.doc.querySelector('#notice [data-notice="lease"]'), null);
  vm.runInContext("render()", app.page);
  assert.equal(app.doc.querySelector('#notice [data-notice="lease"]'), null, "dismissed lease error must stay dismissed");

  // 2. movePoint updates .is-point in place without replacing rail DOM nodes.
  const firstRow = app.doc.getElementById("rail-list")!.children[0];
  const secondRow = app.doc.getElementById("rail-list")!.children[1];
  vm.runInContext("movePoint(1)", app.page);
  assert.ok(app.doc.getElementById("rail-list")!.children[0] === firstRow);
  assert.equal(firstRow.classList.contains("is-point"), false);
  assert.equal(secondRow.classList.contains("is-point"), true);

  // 3. openInboxEntry for non-review items resets slot.tab from review back to chat.
  app.getState().slot.tab = "review";
  vm.runInContext('openInboxEntry(state.graph.inbox[0])', app.page);
  assert.equal(app.getState().slot.tab, "chat");

  // 4. openActOnUri on closed history session omits live-only actions (watch, fork, move, link).
  await vm.runInContext("loadHistory()", app.page);
  vm.runInContext('openActOnUri("history:h1")', app.page);
  const actKeys = app.getState().pickerAll.map((a: { key: string }) => a.key);
  assert.ok(actKeys.includes("Enter") && actKeys.includes("e"));
  assert.equal(actKeys.includes("w"), false);
  assert.equal(actKeys.includes("f"), false);
  assert.equal(actKeys.includes("m"), false);
  vm.runInContext("closePicker()", app.page);

  // 5. Link sheet supports ArrowDown selection among candidates.
  vm.runInContext('openLinkNodesSheet("session:s1")', app.page);
  const linkInput = app.doc.querySelector("#sheet-modal textarea")!;
  app.fireKey(linkInput, "ArrowDown");
  app.fireKey(linkInput, "Enter");
  await app.flushMicrotasks();
  const linkCall = actions.find((a) => a.type === "linkNodes");
  assert.ok(linkCall && typeof linkCall.b === "string" && linkCall.b.includes(":"), "ArrowDown + Enter must link chosen candidate");

  // 6. Clickable entity cards activate via keyboard Enter, ignoring Enter from nested buttons.
  vm.runInContext('openTarget({ type: "workstream", id: "ws-1", scope: "live" })', app.page);
  const card = app.doc.querySelector("#slot-0 .entity-card.is-clickable")!;
  assert.equal(card.getAttribute("tabindex"), "0");
  assert.equal(card.getAttribute("role"), "button");
  const nestedBtn = card.querySelector("button");
  if (nestedBtn) {
    app.fireKey(nestedBtn, "Enter");
    assert.equal(app.getState().slot.target.type, "workstream", "Enter on nested pill must not trigger card handler");
  }
  app.fireKey(card, "Enter");
  assert.equal(app.getState().slot.target.type, "session");
});

test("Projects tile page opens from Home, filters tiles, loads lazy Project Dashboard with diagrams, and navigates with breadcrumbs", async () => {
  const dashCalls: Array<{ method: string; url: string }> = [];
  const graph = sampleGraph({
    projects: [
      {
        id: "p-wal",
        name: "WAL Lock Recovery",
        summary: "Fixes worktree lease recovery and WAL locking. PR #1 is open and session s1 is finishing tests.",
        durable: false,
        inferred: true,
        sessions: ["s1"],
        prs: ["pr-1"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 1,
      },
      {
        id: "p-docs",
        name: "Install Docs Polish",
        summary: "Tightens macOS install steps. Standalone PR with no active terminal.",
        durable: false,
        inferred: true,
        sessions: [],
        prs: [],
        objects: [],
        repositories: ["acme/docs"],
        attention: 0,
      },
    ],
    edges: [
      { from: "session:s1", to: "project:p-wal", kind: "belongsTo", weight: 4, main: false, manual: false },
      { from: "object:pr-1", to: "project:p-wal", kind: "belongsTo", weight: 4, main: false, manual: false },
    ],
  });
  let refreshed = false;
  const app = await bootApp({
    hash: "",
    graph,
    fetchImpl: async (url, init) => {
      const method = String(init?.method ?? "GET").toUpperCase();
      if (url === "/api/config") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            harnesses: [{ harness: "omp", program: "omp acp", missing: null }],
            projectModel: "anthropic/claude-sonnet-5-6:low",
          }),
        };
      }
      if (url === "/api/graph") {
        return { ok: true, status: 200, json: async () => graph };
      }
      if (url === "/api/projects/p-wal/dashboard") {
        dashCalls.push({ method, url });
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: "d1",
            model: "anthropic/claude-sonnet-5-6:low",
            cached: false,
            dashboard: {
              overview: "Rebuilds lease recovery so moved worktrees stay held.",
              statusPoints: ["PR #1 open on feat/wal", "Session s1 ready for review"],
              diagramPlan: {
                complexity: "low",
                rationale: "One focused flow covers worktree lease validation.",
              },
              diagrams: [
                {
                  title: "Lease Flow",
                  caption: "Worktree -> lock check",
                  question: "How does a worktree resolve its lease?",
                  spec: {
                    kind: "flow",
                    direction: "LR",
                    nodes: [
                      { id: "wt", label: "Worktree", kind: "file", status: "changed" },
                      { id: "lock", label: "Lock Check", kind: "module", status: "ok", entityUri: "object:pr-1" },
                    ],
                    edges: [{ from: "wt", to: "lock", label: "verifies", tone: "accent" }],
                  },
                },
              ],
            },
          }),
        };
      }
      if (url === "/api/projects/p-wal/dashboard/refresh") {
        dashCalls.push({ method, url });
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: "d1",
            model: "anthropic/claude-sonnet-5-6:low",
            cached: false,
            dashboard: {
              overview: "Updated overview after manual refresh.",
              statusPoints: ["Checks passing"],
              diagramPlan: {
                complexity: "low",
                rationale: "One focused flow covers worktree lease validation.",
                failures: [{ title: "Lease Flow", reason: "the model did not answer within 60s" }],
              },
              diagrams: [],
            },
          }),
        };
      }
      if (url === "/api/projects/refresh") {
        refreshed = true;
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.startsWith("/api/objects/")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            id: "pr-1",
            key: "acme/turso#1",
            kind: "pullRequest",
            label: "#1 Fix WAL race",
            title: "Fix WAL race",
            state: "open",
            repository: "acme/turso",
            sessions: [],
          }),
        };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Clicking the Home Projects tile opens the Projects tile grid directly.
  const projectsTile = app.doc
    .querySelectorAll("#home-categories .home-tile")
    .find((t) => t.textContent.includes("Projects"))!;
  assert.equal(projectsTile.querySelector(".home-tile-count")!.textContent, "2");
  projectsTile.click();
  assert.equal(app.getState().view, "projects");
  assert.equal(app.doc.getElementById("projects-view")!.hidden, false);
  assert.equal(app.doc.getElementById("projects-grid-view")!.hidden, false);
  assert.equal(app.doc.querySelectorAll(".project-tile").length, 2);

  // Filter narrows tiles live.
  const filterInput = app.doc.getElementById("projects-filter")!;
  filterInput.value = "wal";
  filterInput.dispatchEvent(new FakeEvent("input", { bubbles: true }));
  assert.equal(app.doc.querySelectorAll(".project-tile").length, 1);

  // Recompile button posts /api/projects/refresh.
  app.doc.getElementById("btn-projects-refresh")!.click();
  await app.flushMicrotasks();
  assert.equal(refreshed, true);

  // Clicking the tile opens its Project Dashboard and lazily fetches overview & interactive SVG diagram.
  app.doc.querySelector(".project-tile")!.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().activeProjectId, "p-wal");
  assert.equal(app.doc.getElementById("projects-dash-view")!.hidden, false);
  assert.equal(dashCalls.length, 1);
  assert.equal(dashCalls[0].url, "/api/projects/p-wal/dashboard");
  const dashEl = app.doc.getElementById("projects-dash-view")!;
  const dashText = dashEl.textContent;
  assert.match(dashText, /Rebuilds lease recovery/);
  assert.match(dashText, /Lease Flow/);
  assert.match(dashText, /low complexity/);
  assert.ok(dashEl.querySelector(".project-diagram-card svg.dg-svg"));
  assert.match(dashText, /Worktree/);
  assert.match(dashText, /Lock Check/);
  assert.match(dashText, /#42 Fix WAL race/);
  assert.match(dashText, /Primary session/);

  // Refresh summary button POSTs /dashboard/refresh and updates the rendered overview.
  const refreshSummaryBtn = app.doc
    .querySelectorAll("#projects-dash-view button")
    .find((b) => b.textContent === "Refresh summary")!;
  refreshSummaryBtn.click();
  await app.flushMicrotasks();
  assert.equal(dashCalls[1].method, "POST");
  assert.equal(dashCalls[1].url, "/api/projects/p-wal/dashboard/refresh");
  assert.match(app.doc.getElementById("projects-dash-view")!.textContent, /Updated overview after manual refresh/);

  // A diagram that could not be drawn says why and offers another try.
  assert.match(app.doc.getElementById("projects-dash-view")!.textContent, /Could not draw “Lease Flow”/);
  assert.match(app.doc.getElementById("projects-dash-view")!.textContent, /did not answer within 60s/);
  app.doc
    .querySelectorAll("#projects-dash-view button")
    .find((b) => b.textContent === "Retry")!
    .click();
  await app.flushMicrotasks();
  assert.equal(dashCalls[2].url, "/api/projects/p-wal/dashboard/refresh");

  // Clicking an associated PR jumps into Workspace with a Back breadcrumb to the project dashboard.
  const prCard = app.doc.querySelector("#projects-dash-view .project-pr-card")!;
  prCard.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().view, "workspace");
  assert.equal(app.getState().slot.target.type, "object");
  vm.runInContext("goBackTarget()", app.page);
  assert.equal(app.getState().view, "projects");
  assert.equal(app.getState().activeProjectId, "p-wal");

  // Pressing Esc in Project Dashboard returns to the Projects tile grid.
  app.fireKey(app.doc.body, "Escape");
  assert.equal(app.getState().view, "projects");
  assert.equal(app.getState().activeProjectId, null);
  assert.equal(app.doc.getElementById("projects-grid-view")!.hidden, false);
});

test("projects phase filter pills narrow tiles and show next-step & hygiene metadata", async () => {
  const graph = {
    version: 1,
    generatedAt: 1_700_000_000_000,
    leaseError: null,
    historyCount: 0,
    historyDays: 7,
    projects: [
      {
        id: "p-red",
        name: "Lease recovery",
        summary: "Fixes lease locks.",
        durable: false,
        inferred: true,
        phase: "needsYou",
        phaseReason: "CI failing on #12",
        nextStep: "Fix lease timeout test on #12",
        sessions: ["s1"],
        prs: ["pr-12"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 1,
      },
      {
        id: "p-done",
        name: "Docs refresh",
        summary: "Updated CLI docs.",
        durable: false,
        inferred: true,
        phase: "likelyDone",
        phaseReason: "#7 merged · clean tree",
        nextStep: "Close finished session",
        sessions: ["s2"],
        prs: [],
        mergedPrs: ["pr-7"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 0,
      },
    ],
    workstreams: [],
    overlaps: [],
    inbox: [],
    worktrees: [],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [],
    reviewSeq: 0,
    sessions: [
      {
        id: "s1",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/a",
        folder: "~/w/a",
        repository: "acme/turso",
        branch: "feat/lease",
        title: "Fix leases",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 20,
        unsupported: false,
        objects: [],
        related: [],
      },
      {
        id: "s2",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/b",
        folder: "~/w/b",
        repository: "acme/turso",
        branch: "docs/cli",
        title: "Docs cleanup",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 10,
        unsupported: false,
        objects: [],
        related: [],
      },
    ],
    objects: [
      { id: "pr-12", kind: "pullRequest", label: "#12 Lease locks", state: "open", ciState: "failure", authored: true, inferred: false },
      { id: "pr-7", kind: "pullRequest", label: "#7 CLI docs", state: "merged", authored: true, inferred: false },
    ],
    edges: [],
  };

  const app = await bootApp({
    fetchImpl: async (url: string) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({ projectModel: "anthropic/claude-sonnet-5-6:low" }) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  vm.runInContext("showProjectsView()", app.page);
  assert.equal(app.doc.querySelectorAll(".project-tile").length, 2);
  const pills = app.doc.querySelectorAll("#projects-phase-bar .phase-filter-pill");
  assert.deepEqual(
    pills.map((b) => b.dataset.phaseFilter),
    ["all", "needsYou", "likelyDone"],
  );
  assert.match(app.doc.getElementById("projects-grid-body")!.textContent, /Fix lease timeout test on #12/);
  assert.match(app.doc.getElementById("projects-grid-body")!.textContent, /#7 merged/);

  // Clicking Likely done narrows to only the finished project.
  pills.find((b) => b.dataset.phaseFilter === "likelyDone")!.click();
  const visible = app.doc.querySelectorAll(".project-tile");
  assert.equal(visible.length, 1);
  assert.equal(visible[0].dataset.projectId, "p-done");

  // Pressing Esc resets the phase filter back to All.
  app.fireKey(app.doc.body, "Escape");
  assert.equal(app.getState().projectsPhase, "all");
  assert.equal(app.doc.querySelectorAll(".project-tile").length, 2);
});

test("catch-up panel renders quick wins, safe close-out ACP action, review tab jump, and triage dismiss", async () => {
  const actions: any[] = [];
  const graph = {
    version: 1,
    generatedAt: 1_700_000_000_000,
    leaseError: null,
    historyCount: 0,
    historyDays: 7,
    projects: [
      {
        id: "p-done",
        name: "Docs refresh",
        summary: "Merged #7.",
        durable: false,
        inferred: true,
        phase: "likelyDone",
        phaseReason: "#7 merged · clean tree",
        sessions: ["s-done"],
        prs: [],
        mergedPrs: ["pr-7"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 0,
      },
    ],
    catchUp: {
      quickWins: [
        {
          key: "catchup:merge:pr-9",
          kind: "readyToMergePr",
          stateDigest: "d1",
          title: "#9 Ready PR",
          detail: "Approved · CI green · ready to merge",
          targetUri: "object:pr-9",
          objectId: "pr-9",
          url: "https://github.com/acme/turso/pull/9",
        },
      ],
      readyToClose: [
        {
          key: "catchup:close-merged:s-done",
          kind: "mergedPrSession",
          stateDigest: "d2",
          title: "Docs cleanup",
          detail: "#7 CLI docs merged",
          targetUri: "session:s-done",
          targetTab: "chat",
          sessionId: "s-done",
          safeToClose: true,
          safetyNote: "Clean tree · safe to close",
          closeSessionIds: ["s-done"],
        },
      ],
      missed: [
        {
          key: "catchup:review:s-rev",
          kind: "reviewDue",
          stateDigest: "d3",
          title: "Cache PR review",
          detail: "3 blocks (~2m)",
          targetUri: "session:s-rev",
          targetTab: "review",
          sessionId: "s-rev",
        },
      ],
    },
    workstreams: [],
    overlaps: [],
    inbox: [],
    worktrees: [],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [],
    reviewSeq: 0,
    sessions: [
      {
        id: "s-done",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/done",
        folder: "~/w/done",
        repository: "acme/turso",
        branch: "docs/cli",
        title: "Docs cleanup",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 10,
        unsupported: false,
        objects: [],
        related: [],
      },
      {
        id: "s-rev",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/rev",
        folder: "~/w/rev",
        repository: "acme/turso",
        branch: "feat/cache",
        title: "Cache PR review",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 20,
        unsupported: false,
        objects: [],
        related: [],
      },
    ],
    objects: [
      { id: "pr-7", kind: "pullRequest", label: "#7 CLI docs", state: "merged", authored: true, inferred: false },
      { id: "pr-9", kind: "pullRequest", label: "#9 Ready PR", state: "open", ciState: "success", reviewDecision: "approved", authored: true, inferred: false },
    ],
    edges: [],
  };

  const app = await bootApp({
    fetchImpl: async (url: string, init?: any) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({}) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url === "/api/actions" && init?.method === "POST") {
        actions.push(JSON.parse(init.body));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url.includes("/review")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({ state: "noChanges", scope: { basis: "sessionStart", branch: "feat/cache", head: "abcdef1" } }),
        };
      }
      if (url.includes("/leverage")) {
        return { ok: true, status: 200, json: async () => ({ state: "off" }) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  vm.runInContext("showProjectsView()", app.page);
  const panel = app.doc.getElementById("projects-catchup")!;
  assert.equal(panel.hidden, false);
  assert.equal(panel.querySelectorAll(".catchup-row").length, 3);

  // Close button on Ready to Close row invokes acpClose.
  panel.querySelector(".catchup-close-btn")!.click();
  await app.flushMicrotasks();
  assert.deepEqual(actions[0], { type: "acpClose", session: "s-done" });

  // Dismiss button calls triageMark with the item's key & digest.
  const dismissBtn = panel.querySelector('.catchup-row[data-catchup-key="catchup:merge:pr-9"] .catchup-dismiss-btn')!;
  dismissBtn.click();
  await app.flushMicrotasks();
  assert.deepEqual(actions[1], {
    type: "triageMark",
    items: [{ key: "catchup:merge:pr-9", stateDigest: "d1" }],
    disposition: "seen",
  });

  // Hide/Show toggles panel columns.
  const toggleBtn = panel.querySelectorAll(".catchup-head-actions button").find((b) => b.textContent === "Hide")!;
  toggleBtn.click();
  assert.equal(app.getState().catchUpCollapsed, true);
  assert.equal(panel.querySelectorAll(".catchup-col").length, 0);
  panel.querySelectorAll(".catchup-head-actions button").find((b) => b.textContent === "Show")!.click();
  assert.equal(app.getState().catchUpCollapsed, false);
  assert.equal(panel.querySelectorAll(".catchup-col").length, 3);

  // Clicking a Review Due missed row jumps directly to Workspace on the Review tab.
  const reviewBtn = panel.querySelector('.catchup-row[data-catchup-key="catchup:review:s-rev"] .catchup-row-main')!;
  reviewBtn.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().view, "workspace");
  assert.equal(app.getState().slot.target.id, "s-rev");
  assert.equal(app.getState().slot.tab, "review");
});

test("project dashboard renders primary CTA, worktree/review health drill-downs, nextAction, and risksOrMissed", async () => {
  const graph = {
    version: 1,
    generatedAt: 1_700_000_000_000,
    leaseError: null,
    historyCount: 0,
    historyDays: 7,
    projects: [
      {
        id: "p-health",
        name: "WAL Locking",
        summary: "Fixes lease locks across worktree moves.",
        durable: false,
        inferred: true,
        phase: "stalled",
        phaseReason: "3 blocks waiting for review (~2m)",
        nextStep: "Review 3 blocks (~2m)",
        sessions: ["s-rev"],
        prs: [],
        mergedPrs: ["pr-7"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 0,
        dirtyFiles: 2,
        commitsAhead: 1,
        reviewBlocks: 3,
        reviewMinutes: 2,
        leverageFlags: 0,
      },
    ],
    workstreams: [],
    overlaps: [],
    inbox: [],
    worktrees: [
      {
        id: "wt-1",
        path: "/w/wal",
        folder: "~/w/wal",
        repository: "acme/turso",
        branch: "feat/wal",
        ahead: 1,
        behind: 0,
        dirtyCount: 2,
        modifiedFiles: ["src/wal.rs", "src/lock.rs"],
        sessions: ["s-rev"],
      },
    ],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [
      {
        session: "s-rev",
        subject: { worktree: "/w/wal", head: "abcdef1" },
        mixed: false,
        blocks: { state: "counted", pending: 3, seconds: 110 },
        reading: { state: "unread" },
      },
    ],
    reviewSeq: 0,
    sessions: [
      {
        id: "s-rev",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/wal",
        folder: "~/w/wal",
        repository: "acme/turso",
        branch: "feat/wal",
        worktree: {
          id: "wt-1",
          path: "/w/wal",
          folder: "~/w/wal",
          ahead: 1,
          behind: 0,
          dirtyCount: 2,
          modifiedFiles: ["src/wal.rs", "src/lock.rs"],
        },
        title: "WAL work",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 10,
        unsupported: false,
        objects: [],
        related: [],
      },
    ],
    objects: [
      { id: "pr-7", kind: "pullRequest", label: "#7 Prior fix", state: "merged", authored: true, inferred: false },
    ],
    edges: [],
  };

  const app = await bootApp({
    fetchImpl: async (url: string) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({ projectModel: "anthropic/claude-sonnet-5-6:low" }) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url === "/api/projects/p-health/dashboard") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: "d-health",
            model: "anthropic/claude-sonnet-5-6:low",
            cached: false,
            dashboard: {
              overview: "Tightens WAL locks.",
              nextAction: "Review the 3 pending trueflow blocks before opening a PR.",
              statusPoints: ["2 dirty files remain uncommitted"],
              risksOrMissed: ["No open PR yet for feat/wal"],
              diagrams: [],
            },
          }),
        };
      }
      if (url.includes("/worktrees/wt-1/diff")) return { ok: true, status: 200, json: async () => ({ id: "wt-1", path: "/w/wal", folder: "~/w/wal", files: [], truncated: false }) };
      if (url.includes("/review")) return { ok: true, status: 200, json: async () => ({ state: "noChanges", scope: { basis: "sessionStart", branch: "feat/wal", head: "abcdef1" } }) };
      if (url.includes("/leverage")) return { ok: true, status: 200, json: async () => ({ state: "off" }) };
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  vm.runInContext('openTarget({ type: "project", id: "p-health", scope: "live" })', app.page);
  await app.flushMicrotasks();

  const dash = app.doc.getElementById("projects-dash-view")!;
  const cta = dash.querySelector(".project-primary-cta")!;
  assert.equal(cta.textContent, "Review 3 blocks (~2m)");
  assert.match(dash.textContent, /Review the 3 pending trueflow blocks before opening a PR/);
  assert.match(dash.textContent, /Risks and open items/);
  assert.match(dash.textContent, /No open PR yet for feat\/wal/);
  assert.match(dash.textContent, /2 dirty files/);
  assert.match(dash.textContent, /#7 merged/);

  // Clicking the Worktree health pill opens the worktree diff buffer.
  dash.querySelector('.health-pill[data-health-kind="worktree"]')!.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().view, "workspace");
  assert.equal(app.getState().slot.target.type, "worktree");
  assert.equal(app.getState().slot.target.id, "wt-1");

  // Going back and clicking the Primary CTA opens the session's Review tab.
  vm.runInContext("goBackTarget()", app.page);
  await app.flushMicrotasks();
  app.doc.querySelector("#projects-dash-view .project-primary-cta")!.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().view, "workspace");
  assert.equal(app.getState().slot.target.type, "session");
  assert.equal(app.getState().slot.target.id, "s-rev");
  assert.equal(app.getState().slot.tab, "review");
});

test("SPC backtick opens orchestrator floating command bar with automatic point context, expands into docked drawer on send, streams partial, and Esc closes", async () => {
  const postedPrompts: Array<Record<string, unknown>> = [];
  const postedContexts: Array<Record<string, unknown>> = [];
  const graph = {
    version: 1,
    generatedAt: 1,
    leaseError: null,
    historyCount: 0,
    historyDays: 7,
    dashboardSeq: 1,
    projects: [
      {
        id: "p-orch",
        name: "Switchboard Diagrams",
        summary: "Structured project diagrams",
        durable: false,
        inferred: true,
        phase: "inFlight",
        phaseReason: "1 active session",
        nextStep: "Refine architecture diagram",
        sessions: ["s-1"],
        prs: [],
        repositories: ["acme/sb"],
        attention: 0,
      },
    ],
    workstreams: [],
    overlaps: [],
    inbox: [],
    worktrees: [],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [],
    reviewSeq: 0,
    sessions: [
      {
        id: "s-1",
        harness: "omp",
        root: "omp",
        controlMode: "acpHosted",
        cwd: "/w/sb",
        folder: "~/w/sb",
        repository: "acme/sb",
        branch: "feat/diagrams",
        title: "Diagram IR",
        titleOrigin: "omp",
        liveness: "live",
        activity: "idle",
        subagents: 0,
        modified: 10,
        unsupported: false,
        objects: [],
        related: [],
      },
    ],
    objects: [],
    edges: [],
  };

  const app = await bootApp({
    fetchImpl: async (url: string, init?: { method?: string; body?: string }) => {
      if (url === "/api/config") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            projectModel: "anthropic/claude-sonnet-5-6:low",
            orchestrator: {
              harness: "omp",
              sessionId: null,
              connected: false,
              running: false,
              threads: [],
              available: true,
            },
          }),
        };
      }
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url === "/api/projects/p-orch/dashboard") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: "d-orch",
            model: "anthropic/claude-sonnet-5-6:low",
            cached: true,
            dashboard: {
              overview: "Builds typed diagrams.",
              statusPoints: [],
              risksOrMissed: [],
              diagrams: [
                {
                  title: "Diagram Pipeline",
                  caption: "Stage 1 -> Stage 2",
                  spec: {
                    kind: "flow",
                    nodes: [
                      { id: "n1", label: "Planner", entityUri: "session:s-1" },
                      { id: "n2", label: "Renderer" },
                    ],
                    edges: [{ from: "n1", to: "n2", label: "spec" }],
                  },
                },
              ],
            },
          }),
        };
      }
      if (url === "/api/orchestrator/context" && init?.method === "POST") {
        postedContexts.push(JSON.parse(init.body ?? "{}"));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (url === "/api/orchestrator") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            harness: "omp",
            sessionId: postedPrompts.length > 0 ? "orch-1" : null,
            connected: postedPrompts.length > 0,
            running: postedPrompts.length > 0,
            threads: postedPrompts.length > 0 ? [{ sessionId: "orch-1", harness: "omp", title: "Simplify diagram", cwd: "/state/orchestrator", active: true, createdAt: 1, updatedAt: 1 }] : [],
            available: true,
          }),
        };
      }
      if (url.startsWith("/api/orchestrator/conversation")) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            turns:
              postedPrompts.length > 0
                ? [
                    {
                      id: "u1",
                      role: "user",
                      text: "<switchboard_context>\nScreen: view=projects\n</switchboard_context>\n\nSimplify diagram",
                    },
                    {
                      id: "a1",
                      role: "assistant",
                      steps: [
                        { kind: "tool", name: "mcp__switchboard_diagram_upsert" },
                        { kind: "text", text: "Updated project:p-orch diagram." },
                      ],
                    },
                  ]
                : [],
            earlier: null,
          }),
        };
      }
      if (url === "/api/orchestrator/prompt" && init?.method === "POST") {
        const body = JSON.parse(init.body ?? "{}");
        postedPrompts.push(body);
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ok: true,
            sessionId: "orch-1",
            status: {
              harness: "omp",
              sessionId: "orch-1",
              connected: true,
              running: true,
              threads: [{ sessionId: "orch-1", harness: "omp", title: "Simplify diagram", cwd: "/state/orchestrator", active: true, createdAt: 1, updatedAt: 1 }],
              available: true,
            },
          }),
        };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Open project dashboard, mark s-1, and hover the diagram card.
  vm.runInContext('state.marked.add("s-1"); openTarget({ type: "project", id: "p-orch", scope: "live" })', app.page);
  await app.flushMicrotasks();
  const diagCard = app.doc.querySelector('.project-diagram-card[data-diagram-index="0"]')!;
  diagCard.dispatchEvent(new FakeEvent("mouseenter", { bubbles: false }));

  // Press SPC ` to drop into the floating orchestrator command bar.
  app.doc.dispatchEvent(new FakeEvent("keydown", { key: " " }));
  assert.equal(app.getState().mode, "leader");
  app.doc.dispatchEvent(new FakeEvent("keydown", { key: "`" }));
  await app.flushMicrotasks();

  const dock = app.doc.getElementById("orchestrator-dock")!;
  assert.equal(dock.hidden, false);
  assert.equal(dock.dataset.orchMode, "bar");
  assert.equal(postedContexts.length, 1);
  assert.equal(postedContexts[0].view, "projects");
  assert.equal(postedContexts[0].pointUri, "project:p-orch");
  assert.equal(postedContexts[0].diagramTitle, "Diagram Pipeline");
  assert.deepEqual(postedContexts[0].markedUris, ["session:s-1"]);

  // Context chips render and toggling one excludes it from the submitted context.
  const markedChip = dock.querySelector('.orch-chip[data-context-chip="marked"]')!;
  assert.ok(markedChip);
  markedChip.click();
  assert.equal(
    dock.querySelector('.orch-chip[data-context-chip="marked"]')!.classList.contains("is-excluded"),
    true,
  );

  // Typing a prompt and pressing Enter submits and expands into the docked drawer.
  const input = dock.querySelector("textarea")!;
  input.value = "Simplify this diagram";
  input.dispatchEvent(new FakeEvent("input"));
  input.dispatchEvent(new FakeEvent("keydown", { key: "Enter" }));
  await app.flushMicrotasks();

  assert.equal(postedPrompts.length, 1);
  assert.equal(postedPrompts[0].text, "Simplify this diagram");
  assert.deepEqual((postedPrompts[0].context as Record<string, unknown>).markedUris, []);
  assert.equal((postedPrompts[0].context as Record<string, unknown>).pointUri, "project:p-orch");
  assert.equal(dock.dataset.orchMode, "drawer");
  assert.match(dock.textContent, /Updated project:p-orch diagram/);

  // Streaming partial renders with clickable entity links.
  app.eventSources[0].emit("partial", JSON.stringify({ session: "orch-1", text: "Inspecting session:s-1 now." }));
  await app.flushMicrotasks();
  assert.match(dock.textContent, /Inspecting session:s-1 now/);
  assert.ok(dock.querySelector(".orch-entity-link"));

  // Pressing Esc closes the orchestrator dock cleanly.
  app.doc.dispatchEvent(new FakeEvent("keydown", { key: "Escape" }));
  assert.equal(dock.hidden, true);
});

test("orchestrator suggestions strip applies/dismisses actions and dashboardSeq live-refreshes curated project dashboards", async () => {
  const actionsSent: Array<Record<string, unknown>> = [];
  const appliedIds: string[] = [];
  let dashFetchCount = 0;
  let currentDashOverview = "Initial brief";
  const graph: Record<string, unknown> = {
    version: 1,
    generatedAt: 1,
    leaseError: null,
    historyCount: 0,
    historyDays: 7,
    dashboardSeq: 1,
    dashboardOverridden: ["p-cur"],
    entityOverrides: {
      "project:p-cur": { uri: "project:p-cur", phase: "readyToShip", source: "orchestrator", updatedAt: 1 },
    },
    suggestions: [
      {
        id: "sug-1",
        targetUri: "project:p-cur",
        bucket: "quickWin",
        kind: "nextStep",
        title: "Pin follow-up PR",
        detail: "Link PR #99 to this project.",
        action: { type: "linkNodes", a: "project:p-cur", b: "https://github.com/acme/sb/pull/99" },
        actionLabel: "Link PR #99",
        source: "orchestrator",
        status: "open",
        createdAt: 1,
        updatedAt: 1,
      },
    ],
    projects: [
      {
        id: "p-cur",
        name: "Curated Project",
        summary: "Orchestrator curated summary.",
        durable: false,
        inferred: false,
        phase: "readyToShip",
        phaseReason: "Verified",
        nextStep: "Ship it",
        sessions: [],
        prs: [],
        repositories: ["acme/sb"],
        attention: 0,
      },
    ],
    catchUp: { quickWins: [], readyToClose: [], missed: [] },
    workstreams: [],
    overlaps: [],
    inbox: [],
    worktrees: [],
    artifacts: [],
    watches: [],
    watchEvents: [],
    reviewQueue: [],
    reviewSeq: 0,
    sessions: [],
    objects: [],
    edges: [],
  };

  const app = await bootApp({
    fetchImpl: async (url: string, init?: { method?: string; body?: string }) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({ projectModel: null }) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => structuredClone(graph) };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url === "/api/suggestions/sug-1/apply" && init?.method === "POST") {
        appliedIds.push("sug-1");
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (url === "/api/actions" && init?.method === "POST") {
        actionsSent.push(JSON.parse(init.body ?? "{}"));
        return { ok: true, status: 200, json: async () => ({ ok: true }) };
      }
      if (url === "/api/projects/p-cur/dashboard") {
        dashFetchCount += 1;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: `d-${dashFetchCount}`,
            model: "orchestrator",
            cached: true,
            overridden: true,
            dashboard: {
              overview: currentDashOverview,
              statusPoints: [],
              risksOrMissed: [],
              diagrams: [],
            },
          }),
        };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Projects view renders the Orchestrator Suggestions strip in Catch-Up even when built-in catchUp is empty.
  vm.runInContext("showProjectsView()", app.page);
  await app.flushMicrotasks();
  const catchup = app.doc.getElementById("projects-catchup")!;
  assert.equal(catchup.hidden, false);
  assert.match(catchup.textContent, /Orchestrator Suggestions/);
  assert.match(catchup.textContent, /Pin follow-up PR/);

  // Clicking Apply hits `/api/suggestions/sug-1/apply`.
  const applyBtn = catchup.querySelector('.suggestion-card[data-suggestion-id="sug-1"] .btn.primary')!;
  applyBtn.click();
  await app.flushMicrotasks();
  assert.deepEqual(appliedIds, ["sug-1"]);

  // Open the curated Project Dashboard (works even when projectModel is null!).
  vm.runInContext('openTarget({ type: "project", id: "p-cur", scope: "live" })', app.page);
  await app.flushMicrotasks();
  const dash = app.doc.getElementById("projects-dash-view")!;
  assert.equal(dashFetchCount, 1);
  assert.match(dash.textContent, /Initial brief/);
  assert.match(dash.textContent, /curated/);

  // Bumping dashboardSeq via SSE triggers an immediate live dashboard re-fetch!
  graph.version = 2;
  graph.dashboardSeq = 2;
  currentDashOverview = "Live updated brief from orchestrator";
  app.eventSources[0].emit("version", "2");
  await app.flushMicrotasks();
  await app.flushMicrotasks();
  assert.equal(dashFetchCount, 2);
  assert.match(dash.textContent, /Live updated brief from orchestrator/);

  // Clicking Dismiss on a suggestion dispatches `updateSuggestion` (`dismissed`).
  const dismissBtn = [...dash.querySelectorAll('.suggestion-card[data-suggestion-id="sug-1"] button')].find(
    (b) => b.textContent === "Dismiss",
  )!;
  dismissBtn.click();
  await app.flushMicrotasks();
  assert.ok(
    actionsSent.some((a) => a.type === "updateSuggestion" && a.id === "sug-1" && a.status === "dismissed"),
  );
});

test("interactive project diagrams support multi-archetype rendering, zoom, hover focus, lightbox, entity jump, and exports", async () => {
  const graph = sampleGraph({
    projects: [
      {
        id: "p-multi",
        name: "Lease Stack",
        summary: "Fixes worktree lease recovery across daemon and protocol.",
        durable: false,
        inferred: true,
        phase: "inFlight",
        sessions: ["s1"],
        prs: ["pr-1"],
        objects: [],
        repositories: ["acme/turso"],
        attention: 0,
      },
    ],
  });

  const app = await bootApp({
    graph,
    fetchImpl: async (url: string) => {
      if (url === "/api/config") return { ok: true, status: 200, json: async () => ({ projectModel: "anthropic/claude-sonnet-5-6:low" }) };
      if (url === "/api/graph") return { ok: true, status: 200, json: async () => graph };
      if (url === "/api/history") return { ok: true, status: 200, json: async () => ({ sessions: [], objects: [], edges: [] }) };
      if (url.includes("/conversation")) return { ok: true, status: 200, json: async () => ({ turns: [], earlier: null }) };
      if (url === "/api/projects/p-multi/dashboard") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: "ready",
            digest: "d-multi",
            model: "anthropic/claude-sonnet-5-6:low",
            cached: false,
            dashboard: {
              overview: "Multi-layer recovery across daemon and protocol.",
              statusPoints: ["3 diagrams planned"],
              diagramPlan: {
                complexity: "high",
                rationale: "Architecture, sequence, and state views separate structure, race timing, and lifecycle.",
              },
              diagrams: [
                {
                  title: "System Boundaries",
                  caption: "Daemon and storage boundaries",
                  spec: {
                    kind: "architecture",
                    direction: "LR",
                    groups: [{ id: "g1", label: "Daemon", members: ["probe", "engine"] }],
                    nodes: [
                      { id: "probe", label: "Lease Probe", subtitle: "src/discover.rs", kind: "module", status: "changed", note: "Handles moved worktrees", entityUri: "session:s1" },
                      { id: "engine", label: "Engine", kind: "service", status: "active" },
                    ],
                    edges: [{ from: "probe", to: "engine", label: "liveness", tone: "accent" }],
                  },
                },
                {
                  title: "Rename Race",
                  caption: "Timing window during rename",
                  spec: {
                    kind: "sequence",
                    participants: [
                      { id: "wt", label: "Worktree", kind: "file" },
                      { id: "probe", label: "Probe", kind: "module" },
                    ],
                    steps: [
                      { from: "wt", to: "wt", label: "rename dir", kind: "self" },
                      { from: "probe", to: "wt", label: "read sidecar", kind: "sync", tone: "bad", note: "Fails mid-rename" },
                    ],
                    phases: [{ label: "Race", fromStep: 1, toStep: 2, kind: "critical" }],
                  },
                },
                {
                  title: "Lease States",
                  caption: "Recovery transitions",
                  spec: {
                    kind: "state",
                    states: [
                      { id: "held", label: "Held", kind: "initial", status: "ok" },
                      { id: "lost", label: "Lost", kind: "error", status: "bad" },
                    ],
                    transitions: [
                      { from: "held", to: "lost", label: "rename race", style: "error" },
                      { from: "lost", to: "held", label: "re-probe", style: "recovery" },
                    ],
                  },
                },
              ],
            },
          }),
        };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  vm.runInContext('openTarget({ type: "project", id: "p-multi", scope: "live" })', app.page);
  await app.flushMicrotasks();

  const dash = app.doc.getElementById("projects-dash-view")!;
  const cards = dash.querySelectorAll(".project-diagram-card");
  assert.equal(cards.length, 3);
  assert.deepEqual(
    cards.map((c) => c.dataset.diagramKind),
    ["architecture", "sequence", "state"],
  );
  assert.match(dash.textContent, /Diagrams \(3\)/);
  assert.match(dash.textContent, /high complexity/);

  // Hovering a node activates subgraph focus highlighting and populates the inspector note.
  const archCard = cards[0];
  const archSvg = archCard.querySelector("svg.dg-svg")!;
  const probeNode = archCard.querySelector('.dg-node[data-node-id="probe"]')!;
  probeNode.dispatchEvent(new FakeEvent("mouseenter", { bubbles: false }));
  assert.equal(archSvg.classList.contains("has-focus"), true);
  assert.equal(probeNode.classList.contains("is-hot"), true);
  assert.match(archCard.querySelector(".project-diagram-inspector")!.textContent, /Handles moved worktrees/);

  // Zoom + updates the SVG viewBox width and label; Fit restores it.
  const origVb = archSvg.getAttribute("viewBox")!;
  archCard.querySelector('[data-dg-action="zoom-in"]')!.click();
  const zoomedVb = archSvg.getAttribute("viewBox")!;
  assert.notEqual(zoomedVb, origVb);
  assert.equal(archCard.querySelector('[data-dg-action="zoom-reset"]')!.textContent, "125%");
  archCard.querySelector('[data-dg-action="zoom-reset"]')!.click();
  assert.equal(archSvg.getAttribute("viewBox"), origVb);

  // Copy Mermaid, D2, and SVG buttons emit valid text.
  archCard.querySelector('[data-dg-copy="mermaid"]')!.click();
  archCard.querySelector('[data-dg-copy="d2"]')!.click();
  archCard.querySelector('[data-dg-copy="svg"]')!.click();
  await app.flushMicrotasks();
  assert.equal(app.clipboardWrites.length, 3);
  assert.match(app.clipboardWrites[0], /^flowchart LR/);
  assert.match(app.clipboardWrites[1], /^direction: right/);
  assert.match(app.clipboardWrites[2], /^<svg /);

  // Expand opens the wide fullscreen lightbox modal and Esc closes it cleanly.
  archCard.querySelector('[data-dg-action="expand"]')!.click();
  const sheetModal = app.doc.getElementById("sheet-modal")!;
  assert.equal(app.getState().mode, "sheet");
  assert.equal(app.getState().sheetTag, "diagram");
  assert.equal(sheetModal.classList.contains("is-wide"), true);
  assert.ok(sheetModal.querySelector("svg.dg-svg"));
  app.fireKey(app.doc.body, "Escape");
  assert.equal(app.getState().mode, "normal");
  assert.equal(sheetModal.classList.contains("is-wide"), false);

  // Clicking an entity-linked SVG node jumps directly into that session in Workspace.
  probeNode.click();
  await app.flushMicrotasks();
  assert.equal(app.getState().view, "workspace");
  assert.equal(app.getState().slot.target.type, "session");
  assert.equal(app.getState().slot.target.id, "s1");
});

test("the quest map shows each step, opens details by click, and says when a plan cannot be read", async () => {
  const steps = [
    { state: "done", text: "Build `parser`", backing: { label: "landed", why: "Finished in 97abc416" } },
    { state: "now", text: "Draw the page", doneWhen: "it fits a phone", notes: [] },
    { state: "ahead", text: "Ship", waitsOn: "a review" },
  ];
  const project = {
    id: "plan-1",
    name: "Widget parser",
    durable: false,
    inferred: false,
    sessions: [],
    prs: [],
    objects: [],
    repositories: ["acme/turso"],
    attention: 0,
    questMap: { source: "plan", path: "/w/plans/parser.md", displayPath: "~/w/plans/parser.md", root: "/w", steps },
  };
  const graph = sampleGraph({ projects: [project] });
  const app = await bootApp({
    hash: "#project=plan-1",
    fetchImpl: async (url) => ({
      ok: true,
      status: 200,
      json: async () => (url === "/api/graph" ? graph : url === "/api/config" ? { harnesses: [] } : {}),
    }),
  });
  const dash = () => app.doc.getElementById("projects-dash-view")!;
  const buttons = () => dash().querySelectorAll(".quest-step");

  assert.equal(buttons().length, 3);
  assert.match(dash().querySelector(".quest-map")!.textContent, /1 of 3/);
  assert.equal(buttons()[1].getAttribute("aria-current"), "step");
  assert.match(dash().querySelector(".quest-detail")!.textContent, /it fits a phone/);

  buttons()[0].click();
  assert.equal(buttons()[0].getAttribute("aria-pressed"), "true");
  assert.match(dash().querySelector(".quest-detail")!.textContent, /Landed.*Finished in 97abc416/);
  assert.equal(dash().querySelector(".quest-plan"), null, "a planned project needs no plan");

  // A graph that arrives while a step is open leaves it open.
  project.attention = 1;
  vm.runInContext("renderProjectsView()", app.page);
  assert.match(dash().querySelector(".quest-detail")!.textContent, /Finished in 97abc416/);

  project.questMap = {
    source: "unreadable",
    path: "/w/plans/parser.md",
    displayPath: "~/w/plans/parser.md",
    line: 12,
    why: "`[~]` is not a mark",
  } as never;
  app.getState().graph.projects = [project];
  vm.runInContext("renderProjectsView()", app.page);
  assert.equal(buttons().length, 0);
  assert.match(dash().querySelector(".quest-unreadable")!.textContent, /Line 12: \[~\] is not a mark/);
});
