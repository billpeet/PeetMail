// Finding text in a message's page (Ctrl+F) and marking it. The marks are elements around the
// matching text rather than the CSS highlight API, which older WebKitGTK doesn't have.

/** Elements that start a new line: text on either side of one isn't a phrase. */
const BLOCKS = new Set(
  "ADDRESS ARTICLE BLOCKQUOTE BR CENTER DD DIV DL DT FIGURE FOOTER FORM H1 H2 H3 H4 H5 H6 HEADER HR LI OL P PRE SECTION TABLE TBODY TD TFOOT TH THEAD TR UL".split(" "),
);
const SKIP = new Set(["STYLE", "SCRIPT", "TITLE", "TEXTAREA", "SELECT"]);
/** Characters nobody sees, which newsletters pad their preview text with, and accents written
 * as characters of their own. */
const INVISIBLE = /[\u00ad\u0300-\u036f\u200b-\u200f\u2060\ufeff]/;
/** Between two lines. A search never contains it. */
const BREAK = "\n";
/** Most matches marked in one message: a single letter in a long one is no use to step through. */
export const MOST = 1000;

export const MARK = "data-pm-find";
const STYLE = "all:unset;background:#ffe37a;color:#1a1a1f;border-radius:2px";
const CURRENT = "all:unset;background:#ff9632;color:#1a1a1f;border-radius:2px";

/** One character as it's compared: without case or accents, any space as a space. */
function fold(c: string): string {
  if (/\s/.test(c)) return " ";
  // Only accents go: a Korean syllable is several letters, which all count.
  const plain = c.normalize("NFD").replace(/[\u0300-\u036f]/g, "").normalize("NFC") || c;
  const lower = plain.toLowerCase();
  return lower.length === 1 ? lower : plain;
}

const foldQuery = (q: string) => q.trim().split("").filter((c) => !INVISIBLE.test(c)).map(fold).join("").replace(/ +/g, " ");

function shown(el: Element): boolean {
  return typeof el.checkVisibility === "function" ? el.checkVisibility() : true;
}

/** The text under `root` as it's compared, and where each character of it is. */
function read(root: HTMLElement) {
  const text: string[] = [];
  const nodes: Text[] = [];
  const offsets: number[] = [];
  const add = (c: string, node: Text | null, at: number) => {
    text.push(c);
    nodes.push(node as Text);
    offsets.push(at);
  };
  const lineBreak = () => {
    if (text.length && text.at(-1) !== BREAK) add(BREAK, null, 0);
  };
  const walk = (el: Element) => {
    for (const n of Array.from(el.childNodes)) {
      if (n.nodeType === 3) {
        const data = (n as Text).data;
        for (let i = 0; i < data.length; i++) {
          if (INVISIBLE.test(data[i])) continue;
          const c = fold(data[i]);
          // Runs of spaces show as one (and none starts a line).
          if (c === " " && (text.length === 0 || text.at(-1) === " " || text.at(-1) === BREAK)) continue;
          add(c, n as Text, i);
        }
      } else if (n.nodeType === 1) {
        const child = n as Element;
        const tag = child.tagName.toUpperCase();
        if (SKIP.has(tag) || (tag !== "BR" && !shown(child))) continue;
        if (BLOCKS.has(tag)) lineBreak();
        walk(child);
        if (BLOCKS.has(tag)) lineBreak();
      }
    }
  };
  walk(root);
  return { text: text.join(""), nodes, offsets };
}

/** Marks every match of `query` under `root`, in order: each is the elements around its text
 * (several, where it crosses from one piece of formatting to another). */
export function markText(root: HTMLElement, query: string): HTMLElement[][] {
  const q = foldQuery(query);
  if (!q) return [];
  const { text, nodes, offsets } = read(root);
  type Piece = { from: number; to: number; match: number };
  const pieces = new Map<Text, Piece[]>();
  let found = 0;
  for (let at = text.indexOf(q); at >= 0 && found < MOST; at = text.indexOf(q, at + q.length)) {
    for (let i = at; i < at + q.length; i++) {
      const list = pieces.get(nodes[i]) ?? [];
      if (!list.length) pieces.set(nodes[i], list);
      const last = list.at(-1);
      if (last?.match === found) last.to = offsets[i] + 1;
      else list.push({ from: offsets[i], to: offsets[i] + 1, match: found });
    }
    found++;
  }
  const out: HTMLElement[][] = Array.from({ length: found }, () => []);
  for (const [node, list] of pieces) {
    // From the end, so the offsets of earlier ones still hold.
    for (const p of list.toReversed()) {
      node.splitText(p.to);
      const hit = node.splitText(p.from);
      const mark = root.ownerDocument.createElement("mark");
      mark.setAttribute(MARK, "");
      mark.style.cssText = STYLE;
      hit.replaceWith(mark);
      mark.append(hit);
      out[p.match].unshift(mark);
    }
  }
  // Pieces of one match in different nodes: in reading order, not the order they were made.
  for (const marks of out) if (marks.length > 1) marks.sort((a, b) => (a.compareDocumentPosition(b) & 4 ? -1 : 1));
  return out;
}

export function showCurrent(marks: HTMLElement[], on: boolean) {
  for (const m of marks) {
    m.style.cssText = on ? CURRENT : STYLE;
    m.toggleAttribute("data-current", on);
  }
}

/** Takes the marks out again, leaving the page as it was. */
export function unmark(root: HTMLElement) {
  const parents = new Set<Node>();
  for (const m of Array.from(root.querySelectorAll(`[${MARK}]`))) {
    if (m.parentNode) parents.add(m.parentNode);
    m.replaceWith(...Array.from(m.childNodes));
  }
  for (const p of parents) p.normalize();
}
