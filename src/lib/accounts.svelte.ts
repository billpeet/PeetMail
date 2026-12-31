// Accounts hidden from view, remembered on this PC. In mail they're toggled in the footer
// legend: their mail leaves the inbox, split counts and search, and their events leave the
// calendar. The chat window has its own, for chats and searching them.
import type { AccountId } from "./chat";

function load<Id>(key: string): Id[] {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

class Visibility<Id> {
  #key: string;
  hidden = $state<Id[]>([]);

  constructor(key: string) {
    this.#key = key;
    this.hidden = load(key);
  }

  isHidden(id: Id): boolean {
    return this.hidden.includes(id);
  }

  /** Hides or shows an account. Won't hide the last visible one of `all`. Returns whether anything changed. */
  toggle(id: Id, all: Id[]): boolean {
    if (this.isHidden(id)) {
      this.set(this.hidden.filter((x) => x !== id));
    } else {
      const visible = all.filter((a) => !this.isHidden(a));
      if (visible.length <= 1) return false;
      this.set([...this.hidden, id]);
    }
    return true;
  }

  set(hidden: Id[]) {
    this.hidden = hidden;
    try {
      localStorage.setItem(this.#key, JSON.stringify(hidden));
    } catch {
      // Until the window closes, then.
    }
  }

  /** Hidden ids that are still accounts (drops ones that were signed out). */
  among(all: Id[]): Id[] {
    return this.hidden.filter((h) => all.includes(h));
  }
}

export const visibility = new Visibility<number>("peetmail.hiddenAccounts");
export const chatVisibility = new Visibility<AccountId>("peetmail.hiddenChatAccounts");
