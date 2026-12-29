// Out-of-office replies: what each account's server says about them, for the note in the
// footer and Settings. The server sends them; PeetMail only asks and changes them.
import { api, type OutOfOffice, type OutOfOfficeChange } from "./api";
import { formatSendAt } from "./format";

/** They can be changed in Outlook or Gmail too, so they're asked about again now and then. */
const CHECK_MS = 30 * 60_000;

export type AccountState = { access: boolean; settings: OutOfOffice | null; error?: string };

/** Whether replies are going out now: on, and not only from a later date. */
export function active(s: OutOfOffice | null | undefined, now = new Date()): boolean {
  return !!s?.on && (!s.start || new Date(s.start) <= now) && (!s.end || new Date(s.end) > now);
}

/** "Off", "On until tomorrow, 8:00 am", "Starts Fri, 19 Dec, 5:00 pm". */
export function describe(s: OutOfOffice | null | undefined, now = new Date()): string {
  if (!s?.on || (s.end && new Date(s.end) <= now)) return "Off";
  if (!active(s, now)) return `Starts ${formatSendAt(s.start!, now)}`;
  return s.end ? `On until ${formatSendAt(s.end, now)}` : "On until you turn it off";
}

/** A UTC instant as a datetime-local value, and back. */
export function toLocalInput(at: string | null): string {
  if (!at) return "";
  const d = new Date(at);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}`;
}
export const fromLocalInput = (value: string): string | null => (value ? new Date(value).toISOString() : null);
/** The instant to save for a box that showed `was`: the same one unless it was changed, as a
 * time that comes twice (the clocks going back) doesn't say which it is. */
export const changedInput = (value: string, was: string | null): string | null => (value === toLocalInput(was) ? was : fromLocalInput(value));

class OutOfOfficeStore {
  accounts = $state.raw<Record<number, AccountState>>({});
  /** Re-read each minute, so a start or an end shows when it comes. */
  now = $state(new Date());
  #checked = 0;
  /** Counts each account's changes: an answer from before one is out of date. */
  #saves: Record<number, number> = {};

  #set(id: number, s: AccountState) {
    this.accounts = { ...this.accounts, [id]: s };
  }

  async check(ids: number[]) {
    this.#checked = Date.now();
    await Promise.all(
      ids.map((id) => {
        const saves = this.#saves[id];
        const set = (s: AccountState) => saves === this.#saves[id] && this.#set(id, s);
        return api.outOfOffice(id).then(
          set,
          // What was known stands; Settings says what went wrong.
          (e) => set({ access: true, settings: this.accounts[id]?.settings ?? null, error: String(e) }),
        );
      }),
    );
  }

  /** Checks now and every half hour. `ids` gives the accounts signed in at the time. Returns a stop function. */
  watch(ids: () => number[]): () => void {
    void this.check(ids());
    const timer = setInterval(() => {
      this.now = new Date();
      if (Date.now() - this.#checked >= CHECK_MS) void this.check(ids());
    }, 60_000);
    return () => clearInterval(timer);
  }

  async save(id: number, change: OutOfOfficeChange) {
    const settings = await api.setOutOfOffice(id, change);
    this.#saves[id] = (this.#saves[id] ?? 0) + 1;
    this.#set(id, { access: true, settings });
    this.now = new Date();
  }

  isActive = (id: number) => active(this.accounts[id]?.settings, this.now);
}

export const outOfOffice = new OutOfOfficeStore();
