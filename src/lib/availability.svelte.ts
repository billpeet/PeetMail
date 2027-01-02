// When the people of a meeting are busy, for the event editor: some weeks at a time, so the next
// time everyone's free is there too. Each person is asked about once.
import { api, type Availability, type CalendarEvent } from "./api";
import { addDays, eventTimes, fetchBeyond, localDate, startOfDay } from "./calendar.svelte";
import { ownBusy, type Busy } from "./freeTimes";

/** How far ahead free times are looked for. */
export const AHEAD = 15;
/** How much is asked for at once: enough to still look that far from a later day. */
export const DAYS = 29;
/** Adding several guests asks about them together; a date being typed isn't asked about yet. */
const PAUSE_MS = 250;

/** The event being edited: it doesn't stand in its own way. */
export type Editing = { accountId: number; remoteId: string; seriesMasterId: string | null; series: boolean };
/** What's known of someone: `joined` when meetings that touch are one stretch. */
export type Theirs = { busy: Busy[]; joined: boolean };

/** Where looking for a free time ends, for a meeting on `day`. What's been is no use. */
export function searchEnd(day: Date): Date {
  const today = startOfDay(new Date());
  return addDays(day > today ? day : today, AHEAD);
}

const wire = (d: Date) => d.toISOString().replace(/\.\d+Z$/, "Z");

export class FreeBusy {
  /** address (lowercase) -> when they're busy; null when that can't be seen. */
  people = $state.raw(new Map<string, Theirs | null>());
  own = $state.raw<Busy[]>([]);
  /** When the meeting being edited is, by your calendar: each time of a series. */
  its = $state.raw<{ start: number; end: number }[]>([]);
  ownLoading = $state(false);
  /** Your accounts whose calendar couldn't be had: you may be busy. */
  ownMissing = $state.raw<string[]>([]);
  loading = $state(false);
  error = $state(false);
  needs = $state<string | null>(null);
  unsupported = $state(false);
  /** The first day looked at. */
  from = $state.raw<Date | null>(null);
  #account = 0;
  #editing: Editing | null = null;
  /** Asked, and not answered yet. */
  #asked = new Set<string>();
  #seq = 0;
  #ownSeq = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #ownTimer: ReturnType<typeof setTimeout> | undefined;

  get until(): Date | null {
    return this.from && addDays(this.from, DAYS);
  }

  /** Has what's needed for these people on `day`, asking for what it hasn't. */
  want(account: number, addresses: string[], day: Date, editing: Editing | null) {
    const first = startOfDay(day);
    const covered = this.from && (+first === +this.from || (first > this.from && searchEnd(first) <= this.until!));
    if (account !== this.#account || !covered) {
      this.#account = account;
      this.#editing = editing;
      this.from = first;
      this.reset();
      this.#loadOwn();
    }
    clearTimeout(this.#timer);
    const missing = this.#missing(addresses);
    this.loading = this.#asked.size > 0;
    if (!missing.length || this.needs || this.unsupported) return;
    this.loading = true;
    this.#timer = setTimeout(() => void this.#ask(this.#missing(addresses)), PAUSE_MS);
  }

  /** Forgets the guests, to be asked about again. */
  reset() {
    this.#seq++;
    this.#asked.clear();
    clearTimeout(this.#timer);
    this.people = new Map();
    this.needs = null;
    this.unsupported = false;
    this.error = false;
    this.loading = false;
  }

  /** Forgets everything, your own time too: the next `want` starts over. */
  startOver() {
    this.reset();
    this.from = null;
  }

  stop() {
    this.reset();
    this.#ownSeq++;
    clearTimeout(this.#ownTimer);
  }

  /** Your calendar changed. */
  async refreshOwn() {
    if (this.from && !this.ownLoading) await this.#readOwn(this.#ownSeq);
  }

  #missing(addresses: string[]) {
    return [...new Set(addresses.map((a) => a.toLowerCase()))].filter((a) => !this.people.has(a) && !this.#asked.has(a));
  }

  async #ask(addresses: string[]) {
    const seq = this.#seq;
    const [from, until] = [this.from!, this.until!];
    for (const a of addresses) this.#asked.add(a);
    let answer: Availability | null = null;
    if (addresses.length) answer = await api.availability(this.#account, addresses, wire(from), wire(until)).catch(() => null);
    if (seq !== this.#seq) return;
    for (const a of addresses) this.#asked.delete(a);
    this.error = !answer && addresses.length > 0;
    if (answer) {
      this.needs = answer.needs;
      this.unsupported = answer.unsupported;
      const people = new Map(this.people);
      for (const p of answer.people) people.set(p.address.toLowerCase(), p.known ? { joined: p.joined, busy: p.busy.map((b) => ({ start: Date.parse(b.start), end: Date.parse(b.end), status: b.status })) } : null);
      this.people = people;
    }
    this.loading = this.#asked.size > 0;
  }

  /** Your own time. Until all of it is here, you aren't free. */
  #loadOwn() {
    const seq = ++this.#ownSeq;
    const [from, until] = [this.from!, this.until!];
    this.own = [];
    this.its = [];
    this.ownMissing = [];
    this.ownLoading = true;
    clearTimeout(this.#ownTimer);
    this.#ownTimer = setTimeout(async () => {
      await this.#readOwn(seq); // what's here already shows at once
      if (seq !== this.#ownSeq) return;
      const missing = await fetchBeyond(from, until);
      if (seq !== this.#ownSeq) return;
      const read = await this.#readOwn(seq);
      if (seq !== this.#ownSeq) return;
      this.ownMissing = read ? missing : ["your accounts"];
      this.ownLoading = false;
    }, PAUSE_MS);
  }

  /** From all the calendars you own, also of accounts that don't show: a shared one isn't your time. A Google
   * calendar that's turned off isn't here to count. False when they couldn't be read. */
  async #readOwn(seq: number): Promise<boolean> {
    const [from, until] = [this.from!, this.until!];
    const events = await api.listEvents(from.toISOString(), until.toISOString(), localDate(from), localDate(until)).catch(() => null);
    if (!events || seq !== this.#ownSeq) return false;
    const its = this.#itself(events);
    this.its = events.filter((e) => its.has(e)).map((e) => eventTimes(e)).map((t) => ({ start: t.start.getTime(), end: t.end.getTime() }));
    this.own = events.filter((e) => e.yours && !its.has(e)).flatMap((e) => ownBusy(e, eventTimes(e)) ?? []);
    return true;
  }

  /** The meeting being edited (all of its series, when that's what is), and the invitation to it
   * in another of your accounts or calendars. */
  #itself(events: CalendarEvent[]): Set<CalendarEvent> {
    const editing = this.#editing;
    if (!editing) return new Set();
    // Opened by the series itself, that has no master: it is one.
    const master = editing.series ? (editing.seriesMasterId ?? editing.remoteId) : null;
    const its = events.filter((e) => e.accountId === editing.accountId && (e.remoteId === editing.remoteId || (master !== null && e.seriesMasterId === master)));
    const what = (e: CalendarEvent) => [eventTimes(e).start.getTime(), eventTimes(e).end.getTime(), e.subject, e.organizerAddress?.toLowerCase()].join("\n");
    const same = new Set(its.filter((e) => e.organizerAddress).map(what));
    const where = (e: CalendarEvent) => `${e.accountId} ${e.calendarId ?? ""}`;
    const places = new Set(its.map(where));
    return new Set([...its, ...events.filter((e) => !places.has(where(e)) && same.has(what(e)))]);
  }
}
