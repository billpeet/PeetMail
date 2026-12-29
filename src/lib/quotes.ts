// Finds the earlier messages a reply repeats below (or above) its own text, and folds them
// away behind a "…" button. Works on the sanitized body in the reader's frame. Two shapes:
// a quote in an element of its own (Gmail, Apple Mail, Thunderbird, our own), and Outlook's,
// which only marks where it starts and runs to the end.
//
// When in doubt it folds nothing: hidden text you don't know about is worse than a long
// message. A quote has to say it's one ("On … wrote:", a From/Sent/To block), and nothing of
// the sender's own may show in it. Outlook doesn't mark answers typed inside its quote at
// all, so a message that speaks of them ("see below", "in red") isn't folded either. Nor is
// one with nothing of its own (a bare forward).

/** Elements that hold a quote. */
const HOLDERS = ".gmail_quote, .peetmail_quote, .yahoo_quoted, .protonmail_quote, blockquote[type=cite]";
/** Where Outlook's quote starts: by name (kept by sanitize.rs), then by how it draws the line. */
const NAMED = "#divRplyFwdMsg, #mail-editor-reference-message-container, .ms-outlook-mobile-reference-message";
const STARTS = `${NAMED}, hr, div[style]`;
const ORIGINAL_MESSAGE = /^-{3,}\s*Original Message\s*-{3,}$/i;
/** "On Mon, 2 Nov 2026 at 10:00, Sam wrote:", in the languages it's most often in. */
const WROTE = /(wrote|writes|schrieb|écrit|escribió|escribio|scritto|escreveu|schreef|geschreven|skrev|napisał|napisał\(a\)|kirjoitti)[^:]{0,80}:$/i;
/** How such a line starts. */
const OPENS = /^\s*(On|Am|Le|El|Il|Em|Op|Den|Dnia|W dniu)\s/;
/** The sender's own words in front of one, on its line. */
const OPENS_LATER = /\S\s+(On|Am|Le|El|Il|Em|Op|Den|Dnia|W dniu)\s/;
const isIntro = (text: string) => /[\d@]/.test(text) && text.length < 400 && WROTE.test(text.replace(/\s+/g, " ").trim());
/** The sender's words for answers they typed into the quote. */
const ANSWERS_INSIDE = /\b(below|in-?line|interspersed|highlighted|in (red|blue|green|purple|orange|pink|bold|caps|capitals|colou?r)|(my|our) (answers?|comments?|replies|responses|notes))\b/i;

type Place = { node: Node; offset: number };

/** Folds the quote in `body`. Returns what shows it and hides it again, or null if there's none. */
export function foldQuote(body: HTMLElement): { button: HTMLButtonElement; show: (on: boolean) => void } | null {
  const range = findQuote(body);
  if (!range) return null;
  const doc = body.ownerDocument;
  const held = doc.createElement("div");
  held.append(range.extractContents());
  const button = doc.createElement("button");
  button.type = "button";
  button.tabIndex = -1; // q does it from the keyboard
  button.textContent = "•••";
  range.insertNode(held);
  held.before(button);
  const show = (on: boolean) => {
    held.style.display = on ? "" : "none";
    button.setAttribute("aria-expanded", String(on));
    button.title = button.ariaLabel = on ? "Hide quoted text (Q)" : "Show quoted text (Q)";
  };
  show(false);
  return { button, show };
}

/** The repeated messages, from their "On … wrote:" or header block on; null if none can be folded. */
export function findQuote(body: HTMLElement): Range | null {
  const doc = body.ownerDocument;
  const start = [...body.querySelectorAll<HTMLElement>(STARTS)].find(startsQuote);
  const holders = [...body.querySelectorAll<HTMLElement>(HOLDERS)].filter(
    (el) => !el.parentElement?.closest(HOLDERS) && !(start && start.compareDocumentPosition(el) & (Node.DOCUMENT_POSITION_FOLLOWING | Node.DOCUMENT_POSITION_CONTAINED_BY)),
  );

  const range = doc.createRange();
  if (holders.length) {
    const first = holders[0];
    // Several, or with answers inside: the text only makes sense together with the quotes.
    if (holders.length > 1 || start && !first.contains(start) || !isWholeQuote(first)) return null;
    const intro = first.previousElementSibling;
    range.setStartBefore(intro?.matches(".moz-cite-prefix") ? intro : first);
    range.setEndAfter(first);
  } else if (start) {
    // The line above Outlook's header block belongs to it.
    const rule = start.previousElementSibling;
    range.setStartBefore(rule?.tagName === "HR" ? rule : start);
    range.setEnd(body, body.childNodes.length);
  } else {
    const place = plainTextQuote(body);
    if (!place) return null;
    range.setStart(place.node, place.offset);
    range.setEndAfter(place.of);
  }
  if (isBlank(range.cloneContents())) return null;

  const before = doc.createRange();
  before.setStart(body, 0);
  before.setEnd(range.startContainer, range.startOffset);
  const after = doc.createRange();
  after.setStart(range.endContainer, range.endOffset);
  after.setEnd(body, body.childNodes.length);
  const own = [before.cloneContents(), after.cloneContents()];
  if (own.every(isBlank) || own.some((part) => ANSWERS_INSIDE.test(linesIn(part).join(" ")))) return null;
  return range;
}

/** Whether Outlook's quote starts at this element. */
function startsQuote(el: HTMLElement): boolean {
  const style = (el.getAttribute("style") ?? "").toLowerCase().replace(/\s+/g, "");
  // Outlook on the web and phones: a line of its own width, then the header block.
  if (el.tagName === "HR") return style.includes("display:inline-block") && style.includes("width:98%") && hasHeaders(el.nextElementSibling);
  // Outlook on the desktop: a header block with a line along its top. Its colours are always these.
  return (el.matches(NAMED) || /border:none;border-top:solid#(e1e1e1|b5c4df)/.test(style)) && hasHeaders(el);
}

/** Outlook's From, Sent, To and Subject, in whatever language: labels in bold. */
const hasHeaders = (el: Element | null) => !!el && [...el.querySelectorAll("b, strong")].filter((b) => b.textContent!.trim().endsWith(":")).length >= 3;

/** A holder with nothing of the sender's own in it: an "On … wrote:", then the quote. A
 * forward has its header and text there instead of a blockquote, and isn't a repeat. */
function isWholeQuote(holder: HTMLElement): boolean {
  if (holder.tagName === "BLOCKQUOTE") return !/^\s*Begin forwarded message:/i.test(holder.textContent ?? "");
  const quote = holder.querySelector("blockquote");
  // Yahoo has only the introduction, then the message.
  if (!quote) {
    const text = holder.textContent!.trimStart();
    return holder.matches(".yahoo_quoted") && [...holder.querySelectorAll("div, p, span")].some((el) => isIntro(el.textContent!) && text.startsWith(el.textContent!.trim()));
  }
  const intro = holder.ownerDocument.createRange();
  intro.setStart(holder, 0);
  intro.setEndBefore(quote);
  const above = intro.cloneContents();
  if (/^\s*-{5,}/.test(above.textContent ?? "")) return false; // "---- Forwarded message ----"
  // Gmail names its introduction, so that's known in any language; it ends in a colon in all.
  const named = above.querySelector(".gmail_attr");
  const lines = linesIn(named ?? above);
  const pictures = above.querySelector("img");
  named?.remove();
  if ((named && !isBlank(above)) || pictures) return false;
  if (lines.length === 1) {
    if (named ? !/[:：]$/.test(lines[0]) : !isIntro(lines[0])) return false;
    if (!OPENS.test(lines[0]) && OPENS_LATER.test(lines[0])) return false;
  } else if (lines.length) {
    // It may have wrapped, but nothing comes before it.
    if (!isIntro(lines.join(" ")) || !OPENS.test(lines[0]) || lines.slice(1).some((l) => OPENS.test(l))) return false;
  }
  const rest = holder.ownerDocument.createRange();
  rest.setStartAfter(quote);
  rest.setEnd(holder, holder.childNodes.length);
  const left = rest.cloneContents();
  left.querySelectorAll(".gmail_signature, .gmail_signature_prefix").forEach((s) => s.remove());
  return isBlank(left);
}

/** Elements that go on in the line they're in. */
const INLINE = "a, abbr, b, bdi, bdo, big, cite, code, em, font, i, img, ins, del, label, mark, s, small, span, strike, strong, sub, sup, tt, u, wbr";

/** The lines of text in a part of a message, without the blank ones. */
function linesIn(part: Node): string[] {
  let text = "";
  const walk = (parent: Node) => {
    for (const node of parent.childNodes) {
      if (node.nodeType === 3) text += node.nodeValue!.replace(/\s+/g, " ");
      else if (node.nodeType === 1) {
        const ends = !(node as Element).matches(INLINE);
        if (ends) text += "\n";
        walk(node);
        if (ends) text += "\n";
      }
    }
  };
  walk(part);
  return text.split("\n").map((l) => l.trim()).filter(Boolean);
}

function isBlank(part: DocumentFragment): boolean {
  part.querySelectorAll("style").forEach((s) => s.remove());
  return !part.querySelector("img") && !/[^\s\u00a0\u200b-\u200d\ufeff]/.test(part.textContent ?? "");
}

/** Where the "> " lines at the end of a plain-text message start, with the line that
 * introduces them (without one they may be anything), or an "Original Message" line with its
 * headers. `of`: the element that holds the text. */
function plainTextQuote(body: HTMLElement): (Place & { of: Element }) | null {
  const parts = body.querySelectorAll(".PlainText");
  const plain = body.childElementCount === 1 && body.firstElementChild!.tagName === "PRE" ? body.firstElementChild! : parts.length === 1 ? parts[0] : null;
  if (!plain) return null;
  const lines = linesOf(plain);
  const original = lines.findIndex((l) => ORIGINAL_MESSAGE.test(l.text.trim()));
  if (original >= 0) {
    const headers = lines.slice(original + 1, original + 6).filter((l) => /^\s*[^\s:]{2,20}\s?:\s+\S/.test(l.text));
    return headers.length >= 2 ? { ...lines[original], of: plain } : null;
  }

  const quoted = (l: { text: string }) => l.text.trimStart().startsWith(">");
  const last = lines.findLastIndex((l) => l.text.trim() !== "" && !quoted(l));
  const first = lines.findIndex((l, i) => i > last && quoted(l));
  if (last < 0 || first < 0 || first - last > 2 || lines.some((l, i) => i < last && quoted(l))) return null;
  // The introduction may have wrapped.
  const above = lines[last - 1]?.text ?? "";
  const wrapped = OPENS.test(above) && !OPENS.test(lines[last].text);
  if (!isIntro(wrapped ? `${above} ${lines[last].text}` : lines[last].text)) return null;
  return { ...lines[wrapped ? last - 1 : last], of: plain };
}

/** A plain-text element's lines (split by line breaks and, in <pre>, newlines), and where each starts. */
function linesOf(el: Element): (Place & { text: string })[] {
  const lines: (Place & { text: string })[] = [];
  const pre = el.tagName === "PRE";
  let open = false;
  const walk = (parent: Node) => {
    for (const node of parent.childNodes) {
      if (node.nodeName === "BR") open = false;
      else if (node.nodeType !== 3) walk(node);
      else {
        let offset = 0;
        for (const [i, text] of (pre ? node.nodeValue! : node.nodeValue!.replace(/\n/g, " ")).split("\n").entries()) {
          if (i > 0) open = false;
          if (open) lines.at(-1)!.text += text;
          else lines.push({ node, offset, text });
          open = true;
          offset += text.length + 1;
        }
      }
    }
  };
  walk(el);
  return lines;
}

/** Whether a subject says the message was passed on: what it repeats isn't in the conversation. */
export const isForward = (subject: string) => /^\s*(fwd?|wg|tr|rv|enc|i|vs|doorst)\s*:/i.test(subject);
