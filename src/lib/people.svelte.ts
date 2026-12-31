// Who to suggest while you type a name in an address field, for the composer and the event
// editor. People from your mail and saved contacts come at once, from this PC. A moment later
// your organisation's directory adds whoever else matches, below them: what you're about to
// pick never moves. Contacts and the directory need permission, asked for only when a name
// finds nobody.
import { api, type Contact, type PeopleAccess } from "./api";
import { narrow } from "./contacts";
import { latestOnly, STALE } from "./latest";

/** Long enough that a directory is asked about "priya", not "p", "pr", "pri"… */
export const PAUSE_MS = 200;
const MOST = 12;
const NOT_NOW = "peetmail.peopleNotNow";

/** Names of people picked from a directory: nothing else here knows them. */
const picked = new Map<string, string>();
export const pickedName = (address: string) => picked.get(address.trim().toLowerCase()) ?? null;

function notNow(): number[] {
  try {
    return JSON.parse(localStorage.getItem(NOT_NOW) ?? "[]");
  } catch {
    return [];
  }
}

/** Typing an address out isn't looking for someone. */
const isName = (text: string) => text.length >= 2 && !text.includes("@");

export class PeopleSearch {
  list = $state<Contact[]>([]);
  active = $state(0);
  /** Nobody was found, and the account hasn't been asked for its contacts: offer to. */
  asking = $state(false);
  /** The sign-in is open in the browser. */
  connecting = $state(false);
  error = $state<string | null>(null);

  #account: () => number;
  /** Not suggested: they're in already. */
  #skip: () => string[];
  #text = "";
  #directory: Contact[] = [];
  #timer: ReturnType<typeof setTimeout> | undefined;
  #local = latestOnly((text: string) => api.suggestContacts(text));
  #remote = latestOnly((account: number, text: string) => api.searchPeople(account, text));
  #access = latestOnly((account: number) => api.peopleAccess(account));

  constructor(account: () => number, skip: () => string[] = () => []) {
    this.#account = account;
    this.#skip = skip;
  }

  #show(local: Contact[]) {
    const seen = new Set(this.#skip().map((a) => a.toLowerCase()));
    this.list = [...local, ...this.#directory]
      .filter((c) => {
        const a = c.address.toLowerCase();
        return !seen.has(a) && !!seen.add(a);
      })
      .slice(0, MOST);
  }

  async search(typed: string) {
    this.#stop();
    const text = (this.#text = typed.trim());
    this.active = 0;
    this.error = null;
    this.asking = false;
    if (!text) {
      this.#directory = [];
      this.list = [];
      return;
    }
    // Only who still matches, at once: Enter can never pick someone who no longer does.
    this.#directory = narrow(this.#directory, text);
    this.list = narrow(this.list, text);
    const account = this.#account();
    if (text.length >= 2) this.#timer = setTimeout(() => void this.#searchDirectory(account, text), PAUSE_MS);
    const local = await this.#local(text).catch(() => []);
    if (local === STALE) return;
    this.#show(local);
    this.active = 0;
  }

  async #searchDirectory(account: number, text: string) {
    const found = await this.#remote(account, text).catch(() => []);
    if (found === STALE) return;
    this.#directory = found;
    this.#show(this.list.filter((c) => c.source !== "directory"));
    if (this.active >= this.list.length) this.active = 0;
    if (this.list.length || !isName(text) || notNow().includes(account)) return;
    const access: PeopleAccess | typeof STALE | null = await this.#access(account).catch(() => null);
    if (access && access !== STALE && !access.contacts && !this.list.length) this.asking = true;
  }

  #stop() {
    clearTimeout(this.#timer);
    this.#local.cancel();
    this.#remote.cancel();
    this.#access.cancel();
  }

  /** Something is open under the field. */
  get open() {
    return this.list.length > 0 || this.asking;
  }

  /** Closes what's open, and keeps what's on its way from opening it again. */
  close() {
    this.#stop();
    this.list = [];
    this.#directory = [];
    if (!this.connecting) this.asking = false;
  }

  move(by: 1 | -1) {
    if (this.list.length) this.active = (this.active + by + this.list.length) % this.list.length;
  }

  pick(c: Contact) {
    if (c.source === "directory" && c.name) picked.set(c.address.toLowerCase(), c.name);
    this.close();
  }

  /** Asks for the permission in the browser, then looks again. */
  async connect() {
    const text = this.#text;
    this.connecting = true;
    this.error = null;
    try {
      await api.connectPeople(this.#account());
      this.connecting = false;
      this.asking = false;
      await this.search(text);
    } catch (e) {
      this.error = refusal(e);
    } finally {
      this.connecting = false;
    }
  }

  /** Not asked again for this account here; Settings > Accounts still offers it. */
  decline() {
    localStorage.setItem(NOT_NOW, JSON.stringify([...notNow(), this.#account()]));
    this.close();
  }
}

/** Why a sign-in for more permission came to nothing. Null when you cancelled it. */
export function refusal(e: unknown): string | null {
  const msg = String(e);
  if (msg.endsWith("cancelled")) return null;
  if (/AADSTS90094|AADSTS65001|admin(istrator)? (approval|consent)/i.test(msg)) return "Your organisation needs an admin to approve this.";
  // Cancel, on Microsoft's or Google's own page.
  return /AADSTS65004|access_denied/i.test(msg) ? "You didn't allow it in the browser." : msg;
}
