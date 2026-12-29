// The chat window's state. In memory only: closing the window lets it all go.
//
// Never reload on a timer (src-tauri/src/chat/mod.rs says why). `refresh` runs because the
// user did something: opened the window, came back to it, opened a chat, pressed Ctrl+R.
import {
  chatApi,
  filterChats,
  mergeChats,
  toggleReaction,
  withNewest,
  withOlder,
  type Chat,
  type ChatAccount,
  type ChatMessage,
  type Loaded,
  type Outgoing,
  type Person,
} from "./chat";

const ACCOUNT_KEY = "peetmail.chatAccount";
/** Clicking in and out of the window doesn't ask Teams again within this. */
const REFOCUS_MS = 15_000;

/** What's typed in a chat, kept while you look at another. */
export type Draft = { text: string; mentions: { id: string; name: string }[]; images: { contentType: string; data: string }[]; quote: ChatMessage | null };
const emptyDraft = (): Draft => ({ text: "", mentions: [], images: [], quote: null });

let sends = 0;

class ChatStore {
  accounts = $state<ChatAccount[] | null>(null);
  accountId = $state<number | null>(null);
  chats = $state.raw<Chat[]>([]);
  /** The first list has come (or failed). */
  listed = $state(false);
  moreChats = $state<string | null>(null);
  loading = $state(false);
  error = $state<string | null>(null);
  toast = $state<{ text: string; undo?: () => void; error?: boolean } | null>(null);
  overlay = $state<"new" | "help" | null>(null);
  filter = $state("");
  /** The highlighted chat (j/k), and the open one. */
  cursorId = $state<string | null>(null);
  openId = $state<string | null>(null);
  loaded = $state.raw<Record<string, Loaded>>({});
  loadingOlder = $state(false);
  /** The message keys act on; null means the last one. */
  messageId = $state<string | null>(null);
  reactingTo = $state<string | null>(null);
  editing = $state<ChatMessage | null>(null);
  drafts = $state<Record<string, Draft>>({});

  #refreshing: Promise<void> | null = null;
  #refreshedAt = 0;
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  /** Sends go one at a time, so two quick ones arrive in the order they were written. */
  #sends: Promise<void> = Promise.resolve();

  readonly account = $derived(this.accounts?.find((a) => a.id === this.accountId) ?? null);
  readonly visible = $derived(filterChats(this.chats, this.filter));
  readonly open = $derived(this.chats.find((c) => c.id === this.openId) ?? null);
  readonly thread = $derived(this.openId ? this.loaded[this.openId] : undefined);
  readonly unread = $derived(this.chats.filter((c) => c.unread).length);
  /** Messages keys can act on. */
  readonly #targets = $derived((this.thread?.messages ?? []).filter((m) => !m.event && !m.deleted && !m.pending));
  readonly target = $derived(this.#targets.find((m) => m.id === this.messageId) ?? this.#targets.at(-1) ?? null);

  async init() {
    try {
      this.accounts = await chatApi.accounts();
    } catch (e) {
      this.accounts = [];
      this.error = String(e);
      return;
    }
    if (!this.account) {
      const saved = Number(read(ACCOUNT_KEY));
      const pick = this.accounts.find((a) => a.id === saved) ?? this.accounts.find((a) => a.connected) ?? this.accounts[0];
      this.accountId = pick?.id ?? null;
    }
    if (this.account?.connected) await this.refresh();
  }

  async connect() {
    const id = this.accountId;
    if (id === null) return;
    this.error = null;
    await chatApi.connect(id);
    await this.init();
  }

  switchAccount(id: number) {
    if (id === this.accountId) return;
    this.accountId = id;
    write(ACCOUNT_KEY, String(id));
    this.chats = [];
    this.listed = false;
    this.moreChats = null;
    this.loaded = {};
    this.drafts = {};
    this.openId = this.cursorId = this.messageId = this.reactingTo = null;
    this.editing = null;
    this.error = null;
    this.filter = "";
    this.#refreshing = null;
    if (this.account?.connected) this.refresh();
  }

  /** The window came to the front. */
  refocus() {
    if (!this.account?.connected) return;
    if (Date.now() - this.#refreshedAt > REFOCUS_MS) this.refresh();
    else this.#readOpen();
  }

  /** Reloads the list and the open chat. Calls while one is running share it. */
  refresh(): Promise<void> {
    return (this.#refreshing ??= this.#refresh().finally(() => (this.#refreshing = null)));
  }

  async #refresh() {
    const id = this.accountId;
    if (id === null) return;
    this.loading = true;
    this.#refreshedAt = Date.now();
    try {
      const openId = this.openId;
      const [page] = await Promise.all([chatApi.list(id), openId ? this.#loadNewest(id, openId) : null]);
      if (id !== this.accountId) return;
      // The first page only: what's further down keeps its place and its link.
      this.moreChats = this.chats.length ? this.moreChats : page.next;
      this.chats = mergeChats(this.chats, page.items);
      this.cursorId ??= this.chats[0]?.id ?? null;
      this.error = null;
      this.#readOpen();
    } catch (e) {
      if (id === this.accountId) this.error = String(e);
    } finally {
      if (id === this.accountId) {
        this.listed = true;
        this.loading = false;
      }
    }
  }

  async loadMoreChats() {
    const id = this.accountId;
    const next = this.moreChats;
    if (id === null || !next) return;
    this.moreChats = null;
    try {
      const page = await chatApi.list(id, next);
      if (id !== this.accountId) return;
      // A chat that moved to the top since is already here, and newer.
      this.chats = mergeChats(page.items, this.chats);
      this.moreChats = page.next;
    } catch (e) {
      if (id !== this.accountId) return;
      this.moreChats = next;
      this.show({ text: String(e), error: true });
    }
  }

  async #loadNewest(accountId: number, chatId: string) {
    const page = await chatApi.messages(accountId, chatId);
    if (accountId === this.accountId) this.loaded = { ...this.loaded, [chatId]: withNewest(this.loaded[chatId], page) };
  }

  async openChat(chatId: string) {
    const id = this.accountId;
    if (id === null) return;
    this.cursorId = chatId;
    if (this.openId !== chatId) {
      this.openId = chatId;
      this.messageId = this.reactingTo = null;
      this.editing = null;
    }
    try {
      await this.#loadNewest(id, chatId);
      if (id !== this.accountId) return;
      this.error = null;
      this.#readOpen();
    } catch (e) {
      if (id === this.accountId && this.openId === chatId) this.error = String(e);
    }
  }

  async loadOlder() {
    const id = this.accountId;
    const chatId = this.openId;
    const older = this.thread?.older;
    if (id === null || !chatId || !older || this.loadingOlder) return;
    this.loadingOlder = true;
    try {
      const page = await chatApi.messages(id, chatId, older);
      const have = this.loaded[chatId];
      // Reloaded from the top meanwhile: this page no longer joins up.
      if (id === this.accountId && have?.older === older) this.loaded = { ...this.loaded, [chatId]: withOlder(have, page) };
    } catch (e) {
      this.show({ text: String(e), error: true });
    } finally {
      this.loadingOlder = false;
    }
  }

  /** Marks the open chat read, if you're looking at it and its messages are on screen. */
  #readOpen() {
    const c = this.open;
    if (!c?.unread || !this.loaded[c.id] || !document.hasFocus()) return;
    this.#patchChat(c.id, { unread: false });
    chatApi.markRead(this.accountId!, c.id, c.tenantId).catch((e) => {
      this.#patchChat(c.id, { unread: true });
      this.show({ text: `Couldn't mark the chat read: ${e}`, error: true });
    });
  }

  #patchChat(chatId: string, change: Partial<Chat>) {
    this.chats = this.chats.map((c) => (c.id === chatId ? { ...c, ...change } : c));
  }

  #patchMessage(chatId: string, messageId: string, change: (m: ChatMessage) => ChatMessage | null) {
    const have = this.loaded[chatId];
    if (have) this.loaded = { ...this.loaded, [chatId]: { ...have, messages: have.messages.flatMap((m) => (m.id === messageId ? (change(m) ?? []) : m)) } };
  }

  draft(chatId: string): Draft {
    return this.drafts[chatId] ?? emptyDraft();
  }
  setDraft(chatId: string, change: Partial<Draft>) {
    this.drafts[chatId] = { ...this.draft(chatId), ...change };
  }

  /** Sends to the open chat: shown at once, replaced by Teams' own copy when it's gone. */
  send(out: Outgoing, quoted: ChatMessage | null) {
    const chatId = this.openId;
    if (!chatId) return;
    this.setDraft(chatId, emptyDraft());
    const local: ChatMessage = {
      id: `local-${++sends}`,
      fromId: null,
      fromName: "You",
      mine: true,
      createdAt: new Date().toISOString(),
      edited: false,
      deleted: false,
      html: "",
      editText: null,
      event: null,
      mentionsMe: false,
      quotes: quoted ? [{ messageId: quoted.id, from: quoted.fromName, preview: plainText(quoted.html) }] : [],
      attachments: [],
      reactions: [],
      pending: { state: "sending", out },
    };
    const have = this.loaded[chatId] ?? { messages: [], older: null };
    this.loaded = { ...this.loaded, [chatId]: { ...have, messages: [...have.messages, local] } };
    this.#post(chatId, local);
  }

  #post(chatId: string, local: ChatMessage) {
    const id = this.accountId!;
    this.#sends = this.#sends.then(() => this.#postNow(id, chatId, local));
  }

  async #postNow(id: number, chatId: string, local: ChatMessage) {
    const out = local.pending!.out;
    try {
      const sent = await chatApi.send(id, chatId, out);
      if (id !== this.accountId) return;
      const have = this.loaded[chatId];
      // A reload may have brought it already; merging by id keeps one.
      if (have) this.loaded = { ...this.loaded, [chatId]: withNewest({ ...have, messages: have.messages.filter((m) => m.id !== local.id) }, { items: [sent], next: null }) };
      this.#patchChat(chatId, { preview: out.text || "Picture", previewMine: true, previewFrom: null, lastAt: sent.createdAt, unread: false });
      this.chats = mergeChats(this.chats, []);
    } catch (e) {
      if (id !== this.accountId) return;
      this.#patchMessage(chatId, local.id, (m) => ({ ...m, pending: { state: "failed", out } }));
      this.show({ text: `Not sent: ${e}`, error: true });
    }
  }

  retry(m: ChatMessage) {
    const chatId = this.openId;
    if (!chatId || m.pending?.state !== "failed") return;
    this.#patchMessage(chatId, m.id, (x) => ({ ...x, pending: { state: "sending", out: m.pending!.out } }));
    this.#post(chatId, m);
  }

  discard(m: ChatMessage) {
    if (this.openId && m.pending) this.#patchMessage(this.openId, m.id, () => null);
  }

  async saveEdit(text: string) {
    const m = this.editing;
    const chatId = this.openId;
    if (!m || !chatId) return;
    this.editing = null;
    if (text.trim() === m.editText?.trim()) return;
    try {
      const now = await chatApi.edit(this.accountId!, chatId, m.id, text);
      this.#patchMessage(chatId, m.id, (x) => ({ ...x, ...now, edited: true }));
    } catch (e) {
      // Back in the box, so what was typed isn't lost.
      if (this.openId === chatId && !this.editing) this.editing = { ...m, editText: text };
      this.show({ text: `Couldn't save the edit: ${e}`, error: true });
    }
  }

  async remove(m: ChatMessage) {
    const chatId = this.openId;
    const id = this.accountId;
    if (!chatId || id === null || !m.mine) return;
    this.#patchMessage(chatId, m.id, (x) => ({ ...x, deleted: true }));
    try {
      await chatApi.delete(id, chatId, m.id, false);
      this.show({
        text: "Message deleted",
        undo: async () => {
          try {
            await chatApi.delete(id, chatId, m.id, true);
            this.#patchMessage(chatId, m.id, () => m);
          } catch (e) {
            this.show({ text: `Couldn't bring it back: ${e}`, error: true });
          }
        },
      });
    } catch (e) {
      this.#patchMessage(chatId, m.id, () => m);
      this.show({ text: `Couldn't delete it: ${e}`, error: true });
    }
  }

  async react(m: ChatMessage, emoji: string) {
    const chatId = this.openId;
    if (!chatId) return;
    this.reactingTo = null;
    const { list, on } = toggleReaction(m.reactions, emoji);
    this.#patchMessage(chatId, m.id, (x) => ({ ...x, reactions: list }));
    try {
      await chatApi.react(this.accountId!, chatId, m.id, emoji, on);
    } catch (e) {
      this.#patchMessage(chatId, m.id, (x) => ({ ...x, reactions: m.reactions }));
      this.show({ text: `Couldn't react: ${e}`, error: true });
    }
  }

  quote(m: ChatMessage) {
    if (!this.openId) return;
    this.editing = null;
    this.setDraft(this.openId, { quote: m });
  }

  startEdit(m: ChatMessage) {
    if (!m.mine) return;
    if (m.editText === null) this.show({ text: "This message has formatting or pictures PeetMail can't edit. Edit it in Teams.", error: true });
    else this.editing = m;
  }

  async create(people: Person[], topic: string | null) {
    const id = this.accountId!;
    const made = await chatApi.create(id, people, topic);
    if (id !== this.accountId) return;
    // An existing one-on-one comes back without its last message: keep what's listed.
    if (!this.chats.some((c) => c.id === made.id)) this.chats = mergeChats(this.chats, [made]);
    this.filter = "";
    this.overlay = null;
    await this.openChat(made.id);
  }

  moveCursor(by: number) {
    const list = this.visible;
    if (!list.length) return;
    const i = list.findIndex((c) => c.id === this.cursorId);
    this.cursorId = list[Math.max(0, Math.min(list.length - 1, i < 0 ? 0 : i + by))].id;
  }

  moveMessage(by: number) {
    const list = this.#targets;
    const i = list.findIndex((m) => m.id === this.target?.id);
    // The first press marks the last message, which the keys act on already.
    if (i >= 0) this.messageId = list[this.messageId === null ? i : Math.max(0, Math.min(list.length - 1, i + by))].id;
  }

  show(t: NonNullable<ChatStore["toast"]>) {
    clearTimeout(this.#toastTimer);
    this.toast = t;
    this.#toastTimer = setTimeout(() => (this.toast = null), 6000);
  }
  undo() {
    const run = this.toast?.undo;
    this.toast = null;
    run?.();
  }
}

/** Text of a message's (sanitized) HTML. Parsed inertly: nothing in it loads or runs. */
export function plainText(html: string): string {
  return new DOMParser().parseFromString(html.replace(/<br>|<\/p>/g, " "), "text/html").body.textContent?.trim() ?? "";
}

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function write(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Only a convenience.
  }
}

export const chat = new ChatStore();
