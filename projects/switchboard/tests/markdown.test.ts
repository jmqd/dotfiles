import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

// Loaded as the page loads it: a classic script whose functions become globals.
const page = vm.createContext({});
vm.runInContext(
  readFileSync(new URL("../web/markdown.js", import.meta.url), "utf8"),
  page,
  { filename: "markdown.js" },
);
// Results come from the script's own realm, whose objects strict deep
// equality never matches, so they are copied into this one.
const { parseMarkdown, linkTokens, linkTarget } = Object.fromEntries(
  ["parseMarkdown", "linkTokens", "linkTarget"].map((name) => [
    name,
    (arg: string) => JSON.parse(JSON.stringify(page[name](arg))),
  ]),
) as {
  parseMarkdown: (text: string) => Block[];
  linkTokens: (text: string) => unknown[];
  linkTarget: (url: string) => unknown;
};

type Inline = { type: string; text?: string; url?: string; children?: Inline[] };
type Block = {
  type: string;
  level?: number;
  content?: Inline[];
  lang?: string;
  text?: string;
  blocks?: Block[];
  ordered?: boolean;
  start?: number;
  loose?: boolean;
  items?: { task: boolean | null; blocks: Block[] }[];
  align?: (string | null)[];
  head?: Inline[][];
  rows?: Inline[][][];
};

/** A compact HTML-like spelling of parsed Markdown, to compare whole shapes. */
function show(text: string): string {
  return parseMarkdown(text).map(block).join("");
}

function block(b: Block): string {
  switch (b.type) {
    case "para":
      return `<p>${inline(b.content!)}</p>`;
    case "heading":
      return `<h${b.level}>${inline(b.content!)}</h${b.level}>`;
    case "code":
      return `<code ${b.lang || "-"}>${b.text}</code>`;
    case "rule":
      return "<hr>";
    case "quote":
      return `<quote>${b.blocks!.map(block).join("")}</quote>`;
    case "list": {
      const tag = b.ordered ? `ol${b.start === 1 ? "" : ` ${b.start}`}` : "ul";
      const items = b.items!.map((item) => {
        const task = item.task === null ? "" : item.task ? "[x]" : "[ ]";
        return `<li>${task}${item.blocks.map(block).join("")}</li>`;
      });
      return `<${tag}${b.loose ? " loose" : ""}>${items.join("")}</${tag.split(" ")[0]}>`;
    }
    case "table": {
      const row = (cells: Inline[][]) => `<tr>${cells.map((c) => `<td>${inline(c)}</td>`).join("")}</tr>`;
      return `<table ${b.align!.map((a) => a ?? "-").join(",")}>${row(b.head!)}${b.rows!.map(row).join("")}</table>`;
    }
    default:
      throw new Error(`unknown block ${b.type}`);
  }
}

function inline(content: Inline[]): string {
  return content
    .map((n) => {
      switch (n.type) {
        case "text":
          return n.text!.replaceAll("\n", "<br>");
        case "code":
          return `<c>${n.text}</c>`;
        case "link":
          return `<a ${n.url}>${inline(n.children!)}</a>`;
        default:
          return `<${n.type}>${inline(n.children!)}</${n.type}>`;
      }
    })
    .join("");
}

test("numbered steps are sibling items, with nested bullets under their step", () => {
  assert.equal(
    show("Steps:\n1. First\n2. Second\n   - nested `code`\n   - more\n3. Third"),
    "<p>Steps:</p><ol><li><p>First</p></li><li><p>Second</p><ul><li><p>nested <c>code</c></p></li><li><p>more</p></li></ul></li><li><p>Third</p></li></ol>",
  );
});

test("a numbered list keeps its first number, but a year inside a paragraph starts nothing", () => {
  assert.equal(show("3. three\n4. four"), "<ol 3><li><p>three</p></li><li><p>four</p></li></ol>");
  assert.equal(show("in\n2024. Then"), "<p>in<br>2024. Then</p>");
});

test("a fence between steps ends the list, and the next step resumes its number", () => {
  assert.equal(
    show("1. Run:\n```sh\nmake\n```\n2. Check"),
    "<ol><li><p>Run:</p></li></ol><code sh>make</code><ol 2><li><p>Check</p></li></ol>",
  );
});

test("a fence indented under its item stays in the item", () => {
  assert.equal(
    show("1. Run:\n   ```sh\n   make\n\n   make test\n   ```\n2. Check"),
    "<ol><li><p>Run:</p><code sh>make\n\nmake test</code></li><li><p>Check</p></li></ol>",
  );
});

test("blank lines between items make a list loose; lazy lines join the item's paragraph", () => {
  assert.equal(show("- a\n- b"), "<ul><li><p>a</p></li><li><p>b</p></li></ul>");
  assert.equal(show("- a\n\n- b"), "<ul loose><li><p>a</p></li><li><p>b</p></li></ul>");
  assert.equal(show("- a\nlazy\n- b"), "<ul><li><p>a<br>lazy</p></li><li><p>b</p></li></ul>");
});

test("task items carry their state", () => {
  assert.equal(show("- [x] done\n- [ ] todo"), "<ul><li>[x]<p>done</p></li><li>[ ]<p>todo</p></li></ul>");
});

test("a fence left open while streaming runs to the end of the text", () => {
  assert.equal(show("Text\n```rust\nfn main() {\n    x"), "<p>Text</p><code rust>fn main() {\n    x</code>");
});

test("a longer fence holds a shorter one as text", () => {
  assert.equal(show("````md\n```js\nx\n```\n````"), "<code md>```js\nx\n```</code>");
});

test("underscores inside words and paths are not emphasis", () => {
  assert.equal(
    show("snake_case_name and /a/__init__.py:3 and 2 * 3 * 4"),
    "<p>snake_case_name and /a/__init__.py:3 and 2 * 3 * 4</p>",
  );
});

test("emphasis runs nest", () => {
  assert.equal(show("***x***"), "<p><strong><em>x</em></strong></p>");
  assert.equal(show("*a **b** c*"), "<p><em>a <strong>b</strong> c</em></p>");
  assert.equal(show("_em_ and ~~gone~~"), "<p><em>em</em> and <del>gone</del></p>");
});

test("code spans and escapes keep their characters literal", () => {
  assert.equal(show("`*not em*` and \\*nor this\\*"), "<p><c>*not em*</c> and *nor this*</p>");
  assert.equal(show("`` a ` b ``"), "<p><c>a ` b</c></p>");
  assert.equal(show("an `unclosed span"), "<p>an `unclosed span</p>");
});

test("a pipe inside code or escaped does not part table cells", () => {
  assert.equal(
    show("| Name | Value |\n|:-----|------:|\n| `a|b` | 1 |\n| c \\| d | 2 |"),
    "<table left,right><tr><td>Name</td><td>Value</td></tr><tr><td><c>a|b</c></td><td>1</td></tr><tr><td>c | d</td><td>2</td></tr></table>",
  );
});

test("a table cuts a paragraph short, and a short row is padded", () => {
  assert.equal(
    show("Results:\na | b\n--|--\n1"),
    "<p>Results:</p><table -,-><tr><td>a</td><td>b</td></tr></table><p>1</p>",
  );
  assert.equal(show("a | b\n--|--\n1 |"), "<table -,-><tr><td>a</td><td>b</td></tr><tr><td>1</td><td></td></tr></table>");
});

test("headings, rules, quotes and indented code", () => {
  assert.equal(show("# Title\nText\n---\n\n***"), "<h1>Title</h1><h2>Text</h2><hr>");
  assert.equal(show("> quoted **b**\nlazy\n\nafter"), "<quote><p>quoted <strong>b</strong><br>lazy</p></quote><p>after</p>");
  assert.equal(show("para\n\n    code\n      more\n\nafter"), "<p>para</p><code ->code\n  more</code><p>after</p>");
});

test("links keep their destination and images are links to theirs", () => {
  assert.equal(
    show("[docs](https://x.dev/a_(b)) <https://y.dev> ![alt](https://i.png)"),
    "<p><a https://x.dev/a_(b)>docs</a> <a https://y.dev>https://y.dev</a> <a https://i.png>alt</a></p>",
  );
  assert.equal(show("[not a link] here"), "<p>[not a link] here</p>");
});

test("a link leads only where the daemon or the editor can go", () => {
  assert.deepEqual(linkTarget("https://x.dev"), { type: "url", url: "https://x.dev" });
  assert.deepEqual(linkTarget("slack://channel"), { type: "url", url: "slack://channel" });
  assert.deepEqual(linkTarget("/Users/me/x.rs:12"), { type: "path", path: "/Users/me/x.rs", line: 12 });
  assert.equal(linkTarget("javascript:alert(1)"), null);
  assert.equal(linkTarget("http://x.dev"), null);
  assert.equal(linkTarget("notes.md"), null);
});

test("plain text links URLs, absolute paths and repo refs, not fragments after a word or scheme", () => {
  assert.deepEqual(linkTokens("see /Users/me/x.rs:3. Or o/r#12"), [
    { type: "text", text: "see " },
    { type: "path", path: "/Users/me/x.rs", line: 3, text: "/Users/me/x.rs:3" },
    { type: "text", text: ". Or " },
    { type: "ref", ref: "o/r#12" },
  ]);
  assert.deepEqual(linkTokens("(https://x.dev/a)"), [
    { type: "text", text: "(" },
    { type: "url", url: "https://x.dev/a" },
    { type: "text", text: ")" },
  ]);
  for (const text of ["go/test", "origin/main", "~/src/x", "http://host:8788/x", "a /ab b"]) {
    assert.deepEqual(linkTokens(text), [{ type: "text", text }], text);
  }
});

test("unmatched delimiters and brackets do not hide later valid constructs", () => {
  assert.equal(show("[[a](https://x.dev)"), "<p>[<a https://x.dev>a</a></p>");
  assert.equal(show("*a ``b`` c ``d"), "<p>*a <c>b</c> c ``d</p>");
  assert.equal(show("*a <https://x.dev/`> *b* `"), "<p>*a <a https://x.dev/`>https://x.dev/`</a> <em>b</em> `</p>");
});

test("pathological 8 KB unclosed inline delimiters stay linear and preserve semantics", () => {
  const cases: Array<[string, string, (blocks: Block[]) => void]> = [
    ["unclosed *", "*a ".repeat(2800), (b) => assert.equal(b[0].content!.length, 1)],
    ["unclosed **", "**a ".repeat(2200), (b) => assert.equal(b[0].content!.length, 1)],
    ["unclosed _", "_a ".repeat(2800), (b) => assert.equal(b[0].content!.length, 1)],
    ["unclosed ~~", "~~a ".repeat(2200), (b) => assert.equal(b[0].content!.length, 1)],
    [
      "unclosed distinct backticks",
      Array.from({ length: 120 }, (_, n) => `${"`".repeat(n + 1)}x `).join(""),
      (b) => assert.equal(b[0].content!.length, 1),
    ],
    [
      "unclosed * with unclosed backticks",
      `${"*a ".repeat(1400)}\`\`\` ${"*a ".repeat(1400)}`,
      (b) => assert.equal(b[0].content!.length, 1),
    ],
    ["unclosed [", "[".repeat(8200), (b) => assert.equal(b[0].content!.length, 1)],
    [
      "unclosed [ before link",
      `${"[".repeat(4000)}a](https://x.dev)`,
      (b) => {
        const last = b[0].content![b[0].content!.length - 1];
        assert.equal(last.type, "link");
        assert.equal(last.url, "https://x.dev");
      },
    ],
    ["unclosed ](", "[a](".repeat(2200), (b) => assert.equal(b[0].content!.length, 1)],
    [
      "unclosed * before closed code span",
      `${"*a ".repeat(2200)}\`code\``,
      (b) => assert.equal(b[0].content!.length, 2),
    ],
  ];
  for (const [label, input, verify] of cases) {
    const start = performance.now();
    const blocks = parseMarkdown(input);
    const elapsed = performance.now() - start;
    verify(blocks);
    assert.ok(elapsed < 100, `${label} took ${elapsed.toFixed(1)}ms`);
  }
});

test("links forbid nesting, reject protocol-relative and bare schemes, and keep balanced parens", () => {
  // Nested link inside link label stays plain text instead of emitting nested links.
  assert.equal(show("[[inner](https://a.dev)](https://b.dev)"), "<p><a https://b.dev>[inner](https://a.dev)</a></p>");
  assert.equal(linkTarget("//evil.example/path"), null);
  assert.equal(linkTarget("https://"), null);
  assert.equal(linkTarget("slack://"), null);
  assert.deepEqual(linkTokens("//comment and https:// and a/b/c#12"), [
    { type: "text", text: "//comment and https:// and a/b/c#12" },
  ]);
  assert.deepEqual(linkTokens("see (https://en.wikipedia.org/wiki/Foo_(bar))."), [
    { type: "text", text: "see (" },
    { type: "url", url: "https://en.wikipedia.org/wiki/Foo_(bar)" },
    { type: "text", text: ")." },
  ]);
  // Escaped backslash before table delimiter still ends the row, and list items end tables.
  assert.equal(show("| a | b |\n|---|---|\n| x\\\\ | y |\n- item"), "<table -,-><tr><td>a</td><td>b</td></tr><tr><td>x\\</td><td>y</td></tr></table><ul><li><p>item</p></li></ul>");
});
