// What agents ask you to send (src-tauri/src/agent/requests.rs). A bar says something waits, and
// you open the card yourself: it never comes up while you're typing. What's on the card is what
// goes, so once it says something else you look again first.

import { onAgentRequests, onDraftsChanged, requestsApi, type AgentCard, type AgentWaiting } from "./api";
import { mail } from "./mail.svelte";

/** What you read on a card. */
const says = (c: AgentCard) => JSON.stringify({ ...c, token: null, problem: null });

class AgentRequests {
  waiting = $state.raw<AgentWaiting[]>([]);
  /** The one on the card. */
  id = $state<string | null>(null);
  card = $state.raw<AgentCard | null>(null);
  /** What it says by now, if that's not what the card shows. */
  newer = $state.raw<AgentCard | null>(null);
  error = $state<string | null>(null);
  busy = $state(false);
  #asked = 0;
  #listed = 0;

  get place() {
    return this.waiting.findIndex((w) => w.id === this.id);
  }

  get canSend() {
    return !!this.card && !this.card.problem && !this.newer && !this.busy;
  }

  async init() {
    const stops = await Promise.all([onAgentRequests(() => void this.refresh()), onDraftsChanged(() => void (this.waiting.length && this.refresh()))]);
    await this.refresh();
    return () => stops.forEach((stop) => stop());
  }

  async refresh() {
    const listed = ++this.#listed;
    // Android has no agents.
    const waiting = await requestsApi.waiting().catch(() => []);
    if (listed !== this.#listed) return;
    this.waiting = waiting;
    if (this.id !== null && !this.busy) await this.#look();
  }

  open(id = this.waiting[0]?.id) {
    if (!id) return;
    this.#show(id);
    mail.overlay = "agentrequest";
  }

  /** The card is gone. */
  closed() {
    this.#asked++;
    this.id = this.card = this.newer = this.error = null;
  }

  move(by: number) {
    const next = this.waiting[this.place + by];
    if (next && !this.busy) this.#show(next.id);
  }

  #show(id: string) {
    this.id = id;
    this.card = this.newer = this.error = null;
    void this.#look();
  }

  /** Shows what it says by now, or has another go at what couldn't be fetched. */
  async again() {
    const { newer } = this;
    this.newer = this.error = null;
    if (newer) this.card = newer;
    else await this.#look(true);
  }

  async #look(replace = false) {
    const { id } = this;
    if (id === null) return;
    const asked = ++this.#asked;
    try {
      const card = await requestsApi.card(id);
      if (asked !== this.#asked) return;
      if (!card) {
        this.#close();
        mail.showToast({ text: "The agent isn't asking for that any more. Nothing was sent." });
      } else if (!this.card || replace || says(this.card) === says(card)) {
        this.card = card;
        this.newer = null;
      } else this.newer = card;
    } catch (e) {
      if (asked === this.#asked) this.error = String(e);
    }
  }

  #close() {
    this.closed();
    if (mail.overlay === "agentrequest") mail.overlay = null;
  }

  /** The next one doesn't open by itself: a key meant for this one mustn't decide on that. */
  async #decide(how: (id: string) => Promise<void>) {
    const { id } = this;
    if (id === null || this.busy) return;
    this.busy = true;
    this.error = null;
    try {
      await how(id);
      this.#close();
    } catch (e) {
      this.error = String(e);
    } finally {
      this.busy = false;
    }
    await this.refresh();
  }

  approve() {
    const { card } = this;
    if (!card || !this.canSend) return;
    return this.#decide(async (id) => mail.agentSent(await requestsApi.approve(id, card.token), card.draft));
  }

  decline() {
    return this.#decide(async (id) => {
      await requestsApi.decline(id);
      mail.showToast({ text: "Not sent. It's still in your Drafts." });
    });
  }

  /** You finish it yourself. */
  edit() {
    return this.#decide(async (id) => {
      const draft = await requestsApi.takeOver(id);
      this.#close();
      await mail.openSavedDraft(draft);
    });
  }
}

export const agentRequests = new AgentRequests();
