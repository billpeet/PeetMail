// A message's attachments: what there are, and the one being looked at (AttachmentViewer).

import { api, type Attachment } from "./api";
import { count } from "./format";
import { mail } from "./mail.svelte";
import { stepZoom } from "./zoom";

/** The lists of recent messages: the reader, the viewer and printing all ask. */
const lists = new Map<number, Promise<Attachment[]>>();
export function listAttachments(messageId: number): Promise<Attachment[]> {
  let p = lists.get(messageId);
  if (!p) {
    p = api.listAttachments(messageId);
    p.catch(() => lists.delete(messageId)); // offline, say: asked again next time
    lists.set(messageId, p);
    if (lists.size > 50) lists.delete(lists.keys().next().value!);
  }
  return p;
}

/** A second click within this opens the file in its own app. Windows' default double-click time. */
export const DOUBLE_CLICK_MS = 500;

class Viewer {
  messageId = $state<number | null>(null);
  items = $state.raw<Attachment[]>([]);
  index = $state(0);
  /** Percent of the width it has, or an image's own size up to that. */
  zoom = $state(100);
  /** The click that opened it, and on which file: a second one there is a double-click. */
  #click: { x: number; y: number; at: number; item: Attachment | undefined } | null = null;
  /** The last few files looked at, to step back and forth. */
  #bytes = new Map<string, Promise<ArrayBuffer>>();

  get item(): Attachment | undefined {
    return this.items[this.index];
  }

  show(messageId: number, items: Attachment[], index: number, click?: MouseEvent) {
    this.messageId = messageId;
    this.items = items;
    this.index = index;
    this.zoom = 100;
    this.#click = click ? { x: click.clientX, y: click.clientY, at: performance.now(), item: items[index] } : null;
    mail.overlay = "attachment";
  }

  /** Whether this press is the second half of the double-click whose first half opened it. */
  isSecondClick(e: PointerEvent): boolean {
    const c = this.#click;
    this.#click = null;
    return !!c && e.button === 0 && c.item === this.item && performance.now() - c.at < DOUBLE_CLICK_MS && Math.hypot(e.clientX - c.x, e.clientY - c.y) < 8;
  }

  /** `A`: the attachments of the message you're on, else of the newest that has any. */
  async showCurrent() {
    if (!(await mail.whenOpen())) return;
    const id = this.current;
    if (id === undefined) return mail.showToast({ text: "No attachments here" });
    try {
      const items = await listAttachments(id);
      if (mail.overlay !== null || !(await mail.whenOpen()) || this.current !== id) return; // you've gone on
      if (!items.length) return mail.showToast({ text: "No attachments here" });
      this.show(id, items, 0);
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
  }

  /** `D`: saves all of that message's attachments. */
  async saveCurrent() {
    if (await mail.whenOpen()) await saveAll(this.current);
  }

  /** The message `A` and `D` are about, once its conversation is there (`mail.whenOpen`). */
  get current(): number | undefined {
    const at = mail.focusedMessage;
    return at ? (at.hasAttachments ? at.id : undefined) : mail.thread.findLast((m) => m.hasAttachments)?.id;
  }

  close() {
    if (mail.overlay === "attachment") mail.overlay = null;
  }

  step(by: 1 | -1) {
    if (this.items.length < 2) return;
    this.index = (this.index + by + this.items.length) % this.items.length;
    this.zoom = 100;
  }

  zoomBy(by: 1 | -1) {
    this.zoom = stepZoom(this.zoom, by);
  }

  bytes(messageId: number, a: Attachment): Promise<ArrayBuffer> {
    const key = `${messageId}:${a.id}`;
    let p = this.#bytes.get(key);
    if (!p) {
      p = api.attachmentPreview(messageId, a.id);
      p.catch(() => this.#bytes.delete(key));
      this.#bytes.set(key, p);
      if (this.#bytes.size > 4) this.#bytes.delete(this.#bytes.keys().next().value!);
    }
    return p;
  }

  /** Lets go of the files: they can be large. */
  forget() {
    this.#bytes.clear();
  }
}

export const viewer = new Viewer();

/** Opens an attachment in its own app. */
export async function openInApp(messageId: number, a: Attachment) {
  try {
    await api.openAttachment(messageId, a.id, a.name);
    mail.showToast({ text: `Opening ${a.name}` });
  } catch (e) {
    mail.showToast({ text: String(e), error: true });
  }
}

const fileName = (path: string) => path.split(/[\\/]/).pop();

export async function save(messageId: number, a: Attachment, where = "") {
  try {
    mail.showToast({ text: `Saved ${fileName(await api.downloadAttachment(messageId, a.id, a.name))}${where}` });
  } catch (e) {
    mail.showToast({ text: String(e), error: true });
  }
}

/** Saves all of a message's attachments to Downloads. */
export async function saveAll(messageId: number | undefined) {
  if (messageId === undefined) return mail.showToast({ text: "No attachments here" });
  try {
    mail.showToast({ text: "Saving attachments…" });
    const { saved, failed, error } = await api.saveAllAttachments(messageId);
    if (failed.length) {
      return mail.showToast({ text: `Couldn't save ${failed.join(", ")}: ${error}${saved.length ? ` (${count(saved.length, "other")} saved)` : ""}`, error: true });
    }
    mail.showToast({ text: !saved.length ? "No attachments here" : saved.length === 1 ? `Saved ${fileName(saved[0])}` : `Saved ${count(saved.length, "file")} to Downloads` });
  } catch (e) {
    mail.showToast({ text: String(e), error: true });
  }
}
