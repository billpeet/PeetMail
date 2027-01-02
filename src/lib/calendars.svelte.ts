// The calendars of your Google accounts: which there are, and which are turned on (Settings →
// Calendar). Outlook accounts show their own calendar only, and have none here.
import { api, type GoogleCalendar } from "./api";
import { mail } from "./mail.svelte";

class Calendars {
  list = $state.raw<GoogleCalendar[]>([]);
  /** Google accounts that haven't let PeetMail see their calendars: the permission it takes. */
  needs = $state.raw<Record<number, string>>({});
  #seq = 0;

  /** What's known here; `fresh` asks Google too. Returns what went wrong, by account. */
  async load(fresh = false): Promise<Record<number, string>> {
    const seq = ++this.#seq;
    const google = mail.ownAccounts.filter((a) => a.provider === "google");
    const failed: Record<number, string> = {};
    const answers = await Promise.all(
      google.map(async (a) => {
        try {
          return { id: a.id, ...(await api.listCalendars(a.id, fresh)) };
        } catch (e) {
          failed[a.id] = String(e);
          return null;
        }
      }),
    );
    if (seq !== this.#seq) return failed;
    // One that couldn't be asked keeps what was known.
    this.list = google.flatMap((a) => answers.find((x) => x?.id === a.id)?.calendars ?? this.list.filter((c) => c.accountId === a.id));
    this.needs = Object.fromEntries(answers.flatMap((x) => (x?.needs ? [[x.id, x.needs]] : [])));
    return failed;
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
