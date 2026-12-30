// Find in the open conversation (Ctrl+F): every message is opened, matches are marked in each
// one's page, and Enter goes from one to the next.

import { mail } from "./mail.svelte";
import { markText, showCurrent, unmark } from "./findText";

type Page = { frame: HTMLIFrameElement; body: HTMLElement };
type Match = { message: number; nth: number; marks: HTMLElement[] };

class Find {
  open = $state(false);
  query = $state("");
  /** How many matches there are, and which one you're at (from 0; -1: none). */
  count = $state(0);
  at = $state(-1);
  /** Bumped to put the cursor in the box. */
  focusTick = $state(0);
  /** Messages whose pages are ready to search. */
  #pages = new Map<number, Page>();
  /** Messages there's nothing to wait for: their page is there, or can't be had. */
  #settled = $state.raw<Set<number>>(new Set());
  /** You've gone to a match yourself. Until then you're at the first, also when an earlier
   * message is ready later. */
  #stepped = false;
  #matches: Match[] = [];
  /** What was open before every message was. */
  #before = new Set<number>();
  /** Every message it has opened, once each: one you fold stays folded. */
  #seen = new Set<number>();
  #conversation: string | null = null;
  #queued = false;
  /** The conversation's scroll box. */
  scroller: HTMLElement | null = null;

  /** Some messages are still loading, so there may be more. */
  get loading(): boolean {
    return mail.thread.some((m) => mail.expanded.has(m.id) && !this.#settled.has(m.id));
  }

  start() {
    this.focusTick++;
    if (this.open) return;
    this.open = true;
    this.#stepped = false;
    this.#before = new Set(mail.expanded);
    this.#seen = new Set();
    this.#conversation = mail.threadFor;
    this.openNew();
    this.#search();
  }

  /** Opens the messages that weren't there yet: all of them at first, then any that come in. */
  openNew() {
    if (!this.open || mail.threadFor !== this.#conversation) return;
    const fresh = mail.thread.map((m) => m.id).filter((id) => !this.#seen.has(id));
    if (!fresh.length) return;
    for (const id of fresh) this.#seen.add(id);
    mail.expanded = new Set([...mail.expanded, ...fresh]);
  }

  /** Closes it. The messages it opened fold again, except the one with the match you're at. */
  close() {
    if (!this.open) return;
    const here = this.#matches[this.at]?.message;
    this.open = false;
    for (const p of this.#pages.values()) unmark(p.body);
    this.#matches = [];
    this.count = 0;
    this.at = -1;
    if (mail.threadFor === this.#conversation) {
      mail.expanded = new Set(mail.thread.map((m) => m.id).filter((id) => this.#before.has(id) || id === here));
    }
  }

  setQuery(q: string) {
    this.query = q;
    this.at = -1;
    this.#stepped = false;
    this.#search();
  }

  step(delta: 1 | -1) {
    if (!this.#matches.length) return;
    this.#stepped = true;
    this.#goTo((this.at + delta + this.#matches.length) % this.#matches.length);
  }

  /** A message's page is there, or is there again (its pictures came). */
  add(id: number, frame: HTMLIFrameElement, body: HTMLElement) {
    this.#pages.set(id, { frame, body });
    this.settle(id);
    this.changed();
  }

  remove(id: number, frame: HTMLIFrameElement | undefined) {
    const page = this.#pages.get(id);
    if (page && page.frame !== frame) return; // its new page is there already
    this.#pages.delete(id);
    this.#settled = new Set([...this.#settled].filter((other) => other !== id));
    this.changed();
  }

  /** There's no more to wait for from a message. */
  settle(id: number) {
    if (!this.#settled.has(id)) this.#settled = new Set([...this.#settled, id]);
  }

  /** What can be found has changed: searches again, once, staying at the same match. */
  changed() {
    if (!this.open || this.#queued) return;
    this.#queued = true;
    queueMicrotask(() => {
      this.#queued = false;
      if (this.open) this.#search();
    });
  }

  #search() {
    const was = this.#stepped ? this.#matches[this.at] : undefined;
    this.#matches = [];
    for (const m of mail.thread) {
      const page = this.#pages.get(m.id);
      if (!page) continue;
      unmark(page.body);
      markText(page.body, this.query).forEach((marks, nth) => this.#matches.push({ message: m.id, nth, marks }));
    }
    this.count = this.#matches.length;
    const same = was ? this.#matches.findIndex((m) => m.message === was.message && m.nth === was.nth) : -1;
    if (same < 0) this.at = -1; // the marks it was at are gone
    if (same >= 0) {
      this.at = same;
      showCurrent(this.#matches[same].marks, true);
    } else if (this.#matches.length) {
      this.#goTo(0);
    }
  }

  #goTo(i: number) {
    const from = this.#matches[this.at];
    if (from) showCurrent(from.marks, false);
    this.at = i;
    const to = this.#matches[i];
    showCurrent(to.marks, true);
    // Its page is as tall as its text: the conversation is what scrolls.
    const frame = this.#pages.get(to.message)?.frame;
    const box = this.scroller;
    if (!frame || !box || !to.marks[0]) return;
    const top = frame.getBoundingClientRect().top + to.marks[0].getBoundingClientRect().top - box.getBoundingClientRect().top;
    if (top < 40 || top > box.clientHeight - 60) box.scrollTop += top - box.clientHeight / 3;
  }
}

export const find = new Find();
