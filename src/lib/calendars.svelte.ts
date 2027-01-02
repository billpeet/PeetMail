// The calendars of your Google accounts: which there are, and which are turned on (Settings →
// Calendar). Outlook accounts show their own calendar only, and have none here.
import { api, type GoogleCalendar } from "./api";
import { mail } from "./mail.svelte";

class Calendars {
  list = $state.raw<GoogleCalendar[]>([]);
  /** Google accounts that haven't let PeetMail see their calendars: the permission it takes. */
  needs = $state.raw<Record<number, string>>({});
  #seq: Record<number, number> = {};

  /** What's known here of every account's. */
  async load() {
    const google = mail.ownAccounts.filter((a) => a.provider === "google").map((a) => a.id);
    if (this.list.some((c) => !google.includes(c.accountId))) this.list = this.list.filter((c) => google.includes(c.accountId));
    await Promise.all(google.map((id) => this.loadOne(id, false).catch(() => {})));
  }

  /** One account's; `fresh` asks Google too. */
  async loadOne(accountId: number, fresh: boolean) {
    const seq = (this.#seq[accountId] = (this.#seq[accountId] ?? 0) + 1);
    const answer = await api.listCalendars(accountId, fresh);
    if (seq !== this.#seq[accountId]) return;
    this.list = [...this.list.filter((c) => c.accountId !== accountId), ...answer.calendars];
    const { [accountId]: _, ...others } = this.needs;
    this.needs = answer.needs ? { ...others, [accountId]: answer.needs } : others;
  }

  of(accountId: number): GoogleCalendar[] {
    return this.list.filter((c) => c.accountId === accountId);
  }

  /** Where new events can go besides the account's own calendar: only where you'd see them. */
  writable(accountId: number): GoogleCalendar[] {
    return this.of(accountId).filter((c) => !c.primary && c.canEdit && c.shown);
  }

  /** Events say which calendar they're in when there's more than one. */
  get several(): boolean {
    return mail.ownAccounts.length > 1 || this.list.filter((c) => c.shown).length > 1;
  }

  async setShown(c: GoogleCalendar, shown: boolean) {
    const mark = (on: boolean) => (this.list = this.list.map((x) => (x.accountId === c.accountId && x.id === c.id ? { ...x, shown: on } : x)));
    mark(shown);
    try {
      await api.setCalendarShown(c.accountId, c.id, shown);
    } catch (e) {
      // It's on: what's in it comes with the next sync.
      mail.showToast({ text: shown ? `Couldn't get ${c.name} yet: ${e}` : String(e), error: true });
      await this.load();
    }
  }
}

export const calendars = new Calendars();
