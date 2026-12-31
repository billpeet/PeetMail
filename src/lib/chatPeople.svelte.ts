// Looking people up at several services at once, for the New chat and search boxes.
import { chatApi, type AccountId, type Person } from "./chat";

export type Found = Person & { accountId: AccountId };

export class PeopleSearch {
  /** In the order they came: one found later mustn't move what Enter is about to choose. */
  found = $state.raw<Found[]>([]);
  errors = $state.raw<{ accountId: AccountId; text: string }[]>([]);
  /** Accounts still to answer. */
  waiting = $state(0);
  /** Goes up with each search, so answers to an earlier one are left out. */
  #turn = 0;

  /** Forgets the last search, and whatever is still on its way for it. */
  clear() {
    this.#turn++;
    this.found = [];
    this.errors = [];
    this.waiting = 0;
  }

  /** Asks each account; a slow or broken one doesn't hold up the others. */
  look(accounts: AccountId[], query: string) {
    this.clear();
    const turn = this.#turn;
    this.waiting = accounts.length;
    for (const accountId of accounts) {
      chatApi
        .people(accountId, query)
        .then(
          (people) => turn === this.#turn && (this.found = [...this.found, ...people.map((p) => ({ ...p, accountId }))]),
          (e) => turn === this.#turn && (this.errors = [...this.errors, { accountId, text: String(e) }]),
        )
        .finally(() => turn === this.#turn && this.waiting--);
    }
  }
}
