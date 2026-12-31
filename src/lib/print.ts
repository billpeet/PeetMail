// Prints the conversation (Ctrl+P): the messages that are open, as they are on screen, on white
// pages of their own rather than PeetMail's window. "Save as PDF" is a printer in the dialog.

import type { Attachment, MessageRow, Recipient } from "./api";
import { listAttachments } from "./attachments.svelte";
import { getBody } from "./bodies";
import { unmark } from "./findText";
import { fitScale } from "./fit";
import { longDate, senderName } from "./format";
import { mail } from "./mail.svelte";
import { FRAME_SANDBOX, frameDocument } from "./mailFrame";
import { foldQuote, isForward } from "./quotes";

/** The bodies on screen, by message (MessageBody): with the pictures you've loaded, and quotes
 * folded or not. */
export const shownBodies = new Map<number, HTMLElement>();

/** The width of what's printed on A4 with these margins, in CSS pixels. Letter has a little more. */
const PAGE_WIDTH = 680;

const STYLE = `
  @page { margin: 15mm; }
  html { color-scheme: light; }
  body { margin: 0; font: 14px/1.5 "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif; color: #000; background: #fff; }
  h1 { font-size: 20px; line-height: 1.3; margin: 0 0 16px; overflow-wrap: anywhere; }
  article + article { margin-top: 28px; }
  dl { margin: 0 0 12px; padding: 8px 0; border: solid #999; border-width: 1px 0; font-size: 12px; display: grid; grid-template-columns: max-content 1fr; gap: 2px 12px; break-inside: avoid; break-after: avoid; }
  dt { color: #555; }
  dd { margin: 0; overflow-wrap: anywhere; }
  /* Nothing of a message is drawn outside it, whatever its styles say: not over who it's from,
     nor over the message above. */
  .body { position: relative; contain: paint; overflow-wrap: anywhere; }`;
/** Inside each message: the sender's own styles are in here with it, and reach nothing else.
 * Outlook's mail names a page of its own, which would start each message on a new one. */
const BODY_STYLE = `
  * { page: auto !important; }
  img { max-width: 100%; height: auto; }
  table { max-width: 100%; }
  blockquote { margin: 0 0 0 0.5em; padding-left: 0.75em; border-left: 2px solid #d4d4dc; color: #555; }
  a { color: #3b4fd8; }`;

export type PrintedMessage = {
  message: Pick<MessageRow, "fromName" | "fromAddress" | "to" | "cc" | "receivedAt">;
  attachments: Attachment[];
  body: HTMLElement;
};

const person = (r: { name: string | null; address: string | null }) => (r.name?.trim() && r.name.trim().toLowerCase() !== r.address?.toLowerCase() ? `${r.name.trim()} <${r.address}>` : senderName(r.name, r.address));
const people = (list: Recipient[]) => list.map(person).join(", ");

/** A copy of a body on screen, without what PeetMail added to it: the button that unfolds a
 * quote (and the quote, if it's folded), what Find marked, and the zoom. */
export function cleanCopy(body: HTMLElement): HTMLElement {
  const copy = body.cloneNode(true) as HTMLElement;
  unmark(copy);
  const button = copy.querySelector<HTMLElement>("[data-testid=quote-toggle]");
  const quote = button?.nextElementSibling as HTMLElement | null | undefined;
  if (quote?.style.display === "none") quote.remove();
  button?.remove();
  copy.style.removeProperty("zoom");
  return copy;
}

/** Fills the page to print. Text goes in as text: names and subjects are whatever people typed. */
export function fillPage(doc: Document, subject: string, messages: PrintedMessage[]) {
  const add = (to: Element | ShadowRoot, tag: string, text = "") => {
    const el = doc.createElement(tag);
    el.textContent = text;
    to.append(el);
    return el;
  };
  doc.title = subject;
  add(doc.body, "h1", subject);
  for (const { message: m, attachments, body } of messages) {
    const article = add(doc.body, "article");
    const about = add(article, "dl");
    const line = (label: string, value: string) => {
      if (!value) return;
      add(about, "dt", label);
      add(about, "dd", value);
    };
    line("From", person({ name: m.fromName, address: m.fromAddress }));
    line("To", people(m.to));
    line("Cc", people(m.cc));
    line("Date", longDate(m.receivedAt));
    line("Attachments", attachments.map((a) => a.name).join(", "));
    const holder = add(article, "div");
    holder.className = "body";
    // Messages bring styles for the whole page: a shadow root keeps each one's to itself.
    const root = add(holder, "div").attachShadow({ mode: "open" });
    add(root, "style", BODY_STYLE);
    const inside = add(root, "div");
    for (const { name, value } of Array.from(body.attributes)) if (["style", "bgcolor", "dir", "class"].includes(name)) inside.setAttribute(name, value);
    inside.append(...Array.from(body.childNodes, (n) => doc.importNode(n, true)));
    // Mail laid out for a wide screen is shrunk to the page instead of being cut off.
    const scale = fitScale(PAGE_WIDTH, inside.scrollWidth);
    if (scale < 1) inside.style.setProperty("zoom", String(scale));
  }
}

/** The page last printed. The webview may still be reading it after `print()` returns, and says
 * when it's done only if you didn't cancel, so it can stay until the next one. */
let last: HTMLIFrameElement | null = null;
let printing = false;

/** How long to wait for a message that's still being put on screen. */
const BODY_WAIT_MS = 3000;

/** A message as it is on screen. If it doesn't get there, as it would be: before you've loaded
 * its pictures, and with what it quotes folded (`foldable`). */
async function bodyOf(id: number, foldable: boolean): Promise<HTMLElement> {
  for (const until = performance.now() + BODY_WAIT_MS; !shownBodies.has(id) && performance.now() < until; ) await new Promise((r) => setTimeout(r, 50));
  const shown = shownBodies.get(id);
  if (shown) return cleanCopy(shown);
  const { body } = new DOMParser().parseFromString(await getBody(id), "text/html");
  const quote = foldable ? foldQuote(body) : null;
  if (quote) quote.button.dataset.testid = "quote-toggle";
  return cleanCopy(body);
}

export async function printConversation() {
  if (printing) return; // its dialog is on the way
  printing = true;
  try {
    await print();
  } catch (e) {
    mail.showToast({ text: `Couldn't print: ${e}`, error: true });
  } finally {
    printing = false;
  }
}

async function print() {
  if (!(await mail.whenOpen())) return;
  const subject = mail.current!.subject || "(no subject)";
  const { threadFor, threadAccount, quotesFor } = mail;
  const open = mail.thread.map((m, i) => ({ m, foldable: i > 0 && !isForward(m.subject) && quotesFor !== threadFor })).filter(({ m }) => mail.expanded.has(m.id));
  if (!open.length) return mail.showToast({ text: "Open the messages to print first" });
  const messages = await Promise.all(
    open.map(async ({ m, foldable }): Promise<PrintedMessage> => ({ message: m, body: await bodyOf(m.id, foldable), attachments: m.hasAttachments ? await listAttachments(m.id).catch(() => []) : [] })),
  );
  if (mail.threadFor !== threadFor || mail.threadAccount !== threadAccount) return; // you've gone on
  last?.remove();
  const frame = document.createElement("iframe");
  frame.dataset.testid = "print-page";
  // As in the reader, no script of a sender's runs; printing counts as a dialog.
  frame.setAttribute("sandbox", `${FRAME_SANDBOX} allow-modals`);
  frame.setAttribute("aria-hidden", "true");
  frame.tabIndex = -1;
  frame.style.cssText = `position:fixed;left:-10000px;top:0;width:${PAGE_WIDTH}px;height:1000px;border:0`;
  frame.srcdoc = frameDocument(STYLE, "");
  await new Promise<void>((loaded) => {
    frame.addEventListener("load", () => loaded(), { once: true });
    document.body.append(frame);
  });
  const page = frame.contentWindow!;
  fillPage(page.document, subject, messages);
  // The pictures are in the page already, but have to be decoded to print.
  const pictures = Array.from(page.document.querySelectorAll(".body > div")).flatMap((host) => Array.from(host.shadowRoot!.querySelectorAll("img")));
  await Promise.all(pictures.map((img) => img.decode().catch(() => {})));
  last = frame;
  page.addEventListener("afterprint", () => setTimeout(() => (frame.remove(), last === frame && (last = null))), { once: true });
  const { title, activeElement } = document;
  // What "Save as PDF" suggests as the file's name.
  document.title = subject;
  try {
    page.print();
  } finally {
    document.title = title;
    // The dialog leaves the keyboard in the page that was printed, where no shortcut works.
    if (document.activeElement === frame) frame.blur();
    if (activeElement instanceof HTMLElement && activeElement.isConnected) activeElement.focus({ preventScroll: true });
    window.focus();
  }
}
