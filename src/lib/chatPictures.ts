// Pictures in chat messages, kept in memory so a message drawn again has them in its first
// frame. Going to Rust for one, even from disk, takes long enough to see.
import { chatApi, type AccountId } from "./chat";

/** In characters of data URI: about 45 MB of pictures. */
const MAX = 60_000_000;

export class Pictures {
  #kept = new Map<string, string>();
  #coming = new Map<string, Promise<string>>();
  #size = 0;
  #fetch: (accountId: AccountId, url: string) => Promise<string>;
  #max: number;

  constructor(fetch: (accountId: AccountId, url: string) => Promise<string>, max = MAX) {
    this.#fetch = fetch;
    this.#max = max;
  }

  /** The picture if it's here, without waiting. */
  now(accountId: AccountId, url: string): string | undefined {
    const key = `${accountId} ${url}`;
    const data = this.#kept.get(key);
    if (data !== undefined) {
      // Back of the queue: the ones not seen for longest go first.
      this.#kept.delete(key);
      this.#kept.set(key, data);
    }
    return data;
  }

  /** Fetches a picture, once however many ask. */
  load(accountId: AccountId, url: string): Promise<string> {
    const key = `${accountId} ${url}`;
    let coming = this.#coming.get(key);
    if (!coming) {
      coming = this.#fetch(accountId, url)
        .then((data) => {
          this.#keep(key, data);
          return data;
        })
        .finally(() => this.#coming.delete(key));
      this.#coming.set(key, coming);
    }
    return coming;
  }

  #keep(key: string, data: string) {
    this.#kept.set(key, data);
    this.#size += data.length;
    for (const [old, d] of this.#kept) {
      if (this.#size <= this.#max) break;
      this.#kept.delete(old);
      this.#size -= d.length;
    }
  }
}

export const pictures = new Pictures(chatApi.image);
