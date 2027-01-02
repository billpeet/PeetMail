// When the people of a meeting are busy, for the event editor: a fortnight at a time, so the next
// time everyone's free is there too. Each person is asked about once.
import { api, type Availability } from "./api";
import { addDays, eventTimes, fetchBeyond, localDate, startOfDay } from "./calendar.svelte";
import { ownBusy, type Busy } from "./freeTimes";

/** How far ahead free times are looked for. */
export const DAYS = 15;
/** Adding several guests asks about them together. */
const PAUSE_MS = 250;

/** The event being edited: it doesn't stand in its own way. */
export type Editing = { remoteId: string; seriesMasterId: string | null; series: boolean };

export class FreeBusy {
  /** address (lowercase) -> when they're busy; null when that can't be seen. */
  people = $state.raw(new Map<string, Busy[] | null>());
  own = $state.raw<Busy[]>([]);
  loading = $state(false);
  error = $state(false);
  needs = $state<string | null>(null);
  unsupported = $state(false);
  /** The first day looked at. */
  from = $state.raw<Date | null>(null);
  #account = 0;
  /** Asked, and not answered yet. */
  #asked = new Set<string>();
  #seq = 0;
  #ownSeq = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;

  get until(): Date | null {
    return this.from && addDays(this.from, DAYS);
  }

  /** Has what's needed for these people on `day`, asking for what it hasn't. */
  want(account: number, addresses: string[], day: Date, editing: Editing | null) {
    // The last few days of a fortnight say little about the next free time.
    const covered = this.from && day >= this.from && day < addDays(this.from, DAYS - 7);
    if (account !== this.#account || !covered) {
      this.#account = account;
      this.from = startOfDay(day);
      this.reset();
      void this.#loadOwn(this.from, ++this.#ownSeq, editing);
    }
    clearTimeout(this.#timer);
    const missing = this.#missing(addresses);
    this.loading = this.#asked.size > 0;
    if (!missing.length || this.needs || this.unsupported) return;
    this.loading = true;
    this.#timer = setTimeout(() => void this.#ask(this.#missing(addresses)), PAUSE_MS);
  }

  /** Forgets everybody, to be asked about again. */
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

  stop() {
    this.reset();
    this.#ownSeq++;
  }

  #missing(addresses: string[]) {
    return [...new Set(addresses.map((a) => a.toLowerCase()))].filter((a) => !this.people.has(a) && !this.#asked.has(a));
  }

  async #ask(addresses: string[]) {
    const seq = this.#seq;
    const [from, until] = [this.from!, this.until!];
    for (const a of addresses) this.#asked.add(a);
    let answer: Availability | null = null;
    if (addresses.length) answer = await api.availability(this.#account, addresses, from.toISOString().replace(/\.\d+Z$/, "Z"), until.toISOString().replace(/\.\d+Z$/, "Z")).catch(() => null);
    if (seq !== this.#seq) return;
    for (const a of addresses) this.#asked.delete(a);
    this.error = !answer && addresses.length > 0;
    if (answer) {
      this.needs = answer.needs;
      this.unsupported = answer.unsupported;
      const people = new Map(this.people);
      for (const p of answer.people) people.set(p.address.toLowerCase(), p.known ? p.busy.map((b) => ({ start: Date.parse(b.start), end: Date.parse(b.end), status: b.status })) : null);
      this.people = people;
    }
    this.loading = this.#asked.size > 0;
  }

  /** Your own time, from all your calendars, also those not showing. */
  async #loadOwn(from: Date, seq: number, editing: Editing | null) {
    const to = addDays(from, DAYS);
    const read = async () => {
      const events = await api.listEvents(from.toISOString(), to.toISOString(), localDate(from), localDate(to)).catch(() => []);
      if (seq !== this.#ownSeq) return;
      const it = (e: { remoteId: string; seriesMasterId: string | null }) => !!editing && (e.remoteId === editing.remoteId || (editing.series && !!editing.seriesMasterId && e.seriesMasterId === editing.seriesMasterId));
      this.own = events.filter((e) => !it(e)).flatMap((e) => ownBusy(e, eventTimes(e)) ?? []);
    };
    this.own = [];
    await read();
    if (seq !== this.#ownSeq) return;
    await fetchBeyond(from, to);
    if (seq === this.#ownSeq) await read();
  }
}
