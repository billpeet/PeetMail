// Searching events from the calendar (/): what's on this PC as you type, then what the services
// have further back and ahead.
import { api, type CalendarEvent } from "./api";
import { visibility } from "./accounts.svelte";
import { calendar, eventTimes, isShown } from "./calendar.svelte";

/** Typing goes on for a moment before a server is asked. */
const PAUSE_MS = 400;
/** One letter would find nearly everything. */
const ENOUGH = 2;

export type Found = { title: string; events: CalendarEvent[] };

/**
 * What's coming first, soonest on top, then what's been, latest on top. Of a series only the next
 * and the last time show. One the server gave as a series, with none of its times here, is apart:
 * its own date is only when it began.
 */
export function arrange(events: CalendarEvent[], now: Date): Found[] {
  const key = (accountId: number, id: string) => `${accountId}:${id}`;
  const all = [...new Map(events.map((e) => [e.id, e])).values()];
  const timed = all.filter((e) => e.eventType !== "seriesMaster");
  const here = new Set(timed.flatMap((e) => (e.seriesMasterId ? [key(e.accountId, e.seriesMasterId)] : [])));
  const start = (e: CalendarEvent) => eventTimes(e).start.getTime();
  const oncePerSeries = (list: CalendarEvent[]) => {
    const seen = new Set<string>();
    return list.filter((e) => {
      if (!e.seriesMasterId) return true;
      const k = key(e.accountId, e.seriesMasterId);
      return !seen.has(k) && !!seen.add(k);
    });
  };
  const over = (e: CalendarEvent) => eventTimes(e).end <= now;
  return [
    { title: "Coming up", events: oncePerSeries(timed.filter((e) => !over(e)).sort((a, b) => start(a) - start(b))) },
    { title: "Earlier", events: oncePerSeries(timed.filter(over).sort((a, b) => start(b) - start(a))) },
    { title: "Repeating events", events: all.filter((e) => e.eventType === "seriesMaster" && !here.has(key(e.accountId, e.remoteId))).sort((a, b) => start(b) - start(a)) },
  ].filter((g) => g.events.length);
}

class EventSearch {
  open = $state(false);
  query = $state("");
  #local = $state.raw<CalendarEvent[]>([]);
  #server = $state.raw<CalendarEvent[]>([]);
  /** The services are being asked. */
  looking = $state(false);
  /** Accounts that couldn't be. */
  failed = $state.raw<string[]>([]);
  groups = $derived(arrange([...this.#server, ...this.#local].filter(isShown), new Date()));
  /** In the order they show. */
  results = $derived(this.groups.flatMap((g) => g.events));
  active = $state(0);
  /** Goes up when the box is to have the cursor. */
  focused = $state(0);
  #seq = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;

  get enough(): boolean {
    return this.query.trim().length >= ENOUGH;
  }

  /** Opens it, or goes back to its box. */
  start() {
    this.open = true;
    this.focused++;
  }

  end() {
    this.open = false;
    this.set("");
  }

  set(query: string) {
    this.query = query;
    this.active = 0;
    const seq = ++this.#seq;
    clearTimeout(this.#timer);
    // Nor what other words found: Enter would open it.
    this.#local = [];
    this.#server = [];
    this.failed = [];
    this.looking = this.enough;
    if (!this.enough) return;
    const q = query.trim();
    api.searchEvents(q).then((found) => seq === this.#seq && (this.#local = found), () => {});
    this.#timer = setTimeout(async () => {
      const found = await api.searchEventsServer(q, visibility.hidden).catch(() => ({ events: [], failed: ["your accounts"] }));
      // It may have changed, or taken out, what was here.
      const local = await api.searchEvents(q).catch(() => null);
      if (seq !== this.#seq) return;
      if (local) this.#local = local;
      this.#server = found.events;
      this.failed = found.failed;
      this.looking = false;
    }, PAUSE_MS);
  }

  /** An event changed while its search was open: look again at what's here. */
  async refresh() {
    if (!this.open || !this.enough) return;
    const seq = this.#seq;
    const found = await api.searchEvents(this.query.trim()).catch(() => null);
    if (!found || seq !== this.#seq) return;
    // What the server found is here too now; what's gone from here is gone.
    const ids = new Set(found.map((e) => e.id));
    this.#server = this.#server.filter((e) => ids.has(e.id));
    this.#local = found;
    this.active = Math.max(0, Math.min(this.active, this.results.length - 1));
  }

  move(n: 1 | -1) {
    const last = this.results.length - 1;
    this.active = Math.max(0, Math.min(last, this.active + n));
  }

  /** Goes to its day, which is there when the search closes. */
  async goTo(e: CalendarEvent) {
    if (e.eventType !== "seriesMaster") await calendar.show(eventTimes(e).start);
  }
}

export const eventSearch = new EventSearch();
