// The chat window's state. What it shows comes from chat.db through Rust (local queries), so
// nothing waits on the network; Teams brings that up to date behind it.
//
// Never reload on a timer (src-tauri/src/chat/teams/mod.rs says why). `refresh` runs because the
// user did something: opened the window, came back to it, opened a chat, pressed Ctrl+R. With a
// sync server, Rust also says when something has arrived (`arrived`).
import {
  chatApi,
  emptyDraft,
  isEmptyDraft,
  latestFirst,
  pendingBubble,
  toggleReaction,
  SERVICE,
  type AccountId,
  type Chat,
  type ChatAccount,
  type ChatListing,
  type ChatMessage,
  type Draft,
  type Hit,
  type LiveChange,
  type LiveStatus,
  type Loaded,
  type Outgoing,
  type Pending,
  type Person,
  type Quote,
  type Sent,
  type View,
} from "./chat";
import { formatSendAt } from "./format";

const ACCOUNT_KEY = "peetmail.chatAccount";
/** Clicking in and out of the window doesn't ask Teams again within this. */
const REFOCUS_MS = 15_000;
/** Going past a chat with j or k doesn't read it, or ask Teams about it. */
const DWELL_MS = 700;
const SAVE_DRAFT_MS = 400;
/** Timers don't count time asleep, and can't be set further than weeks ahead. */
const WAKE_CHECK_MS = 60_000;

class ChatStore {
  accounts = $state<ChatAccount[] | null>(null);
  accountId = $state<AccountId | null>(null);
  chats = $state.raw<Chat[]>([]);
  /** There's something to show: chats from disk, or the first answer from Teams. */
  listed = $state(false);
  moreChats = $state<string | null>(null);
  live = $state.raw<LiveStatus>({ state: "off", detail: null });
  loading = $state(false);
  error = $state<string | null>(null);
  toast = $state<{ text: string; undo?: boolean; error?: boolean } | null>(null);
  overlay = $state<"new" | "help" | "jump" | "snooze" | null>(null);
  view = $state<View>("inbox");
  /** The highlighted chat (j/k), and the open one. */
  cursorId = $state<string | null>(null);
  openId = $state<string | null>(null);
  loaded = $state.raw<Record<string, Loaded>>({});
  outbox = $state.raw<Pending[]>([]);
  /** Where the open chat had been read to when it was opened: what's after it is new. */
  newFrom = $state<number | null>(null);
  loadingOlder = $state(false);
  /** The message keys act on; null means the last one. */
  messageId = $state<string | null>(null);
  reactingTo = $state<string | null>(null);
  editing = $state<ChatMessage | null>(null);
  drafts = $state<Record<string, Draft>>({});
  /** What z takes back: the last thing done, whether or not its message still shows. */
  undoable = $state.raw<(() => void) | null>(null);

  #liveHeard = 0;
  #refreshing: Promise<void> | null = null;
  #refreshedAt = 0;
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  #dwellTimer: ReturnType<typeof setTimeout> | undefined;
  #wakeTimer: ReturnType<typeof setTimeout> | undefined;
  #draftTimers = new Map<string, ReturnType<typeof setTimeout>>();
  /** Queueing goes one at a time, so two quick messages arrive in the order they were written. */
  #queueing: Promise<void> = Promise.resolve();
  /** So does reading what arrived back from disk: the last read is the latest. */
  #arriving: Promise<void> = Promise.resolve();

  readonly account = $derived(this.accounts?.find((a) => a.id === this.accountId) ?? null);
  /** What to call where these chats live. */
  readonly service = $derived(SERVICE[this.account?.provider ?? "teams"]);
  readonly inbox = $derived(this.chats.filter((c) => !c.done));
  /** Snoozed ones first, soonest back on top. */
  readonly done = $derived.by(() => {
    const snoozed = this.chats.filter((c) => c.done && c.wakeAt !== null).sort((a, b) => a.wakeAt! - b.wakeAt!);
    return [...snoozed, ...this.chats.filter((c) => c.done && c.wakeAt === null)];
  });
  readonly visible = $derived(this.view === "done" ? this.done : this.inbox);
  readonly open = $derived(this.chats.find((c) => c.id === this.openId) ?? null);
  readonly current = $derived(this.visible.find((c) => c.id === this.cursorId) ?? null);
  readonly thread = $derived(this.openId ? this.loaded[this.openId] : undefined);
  readonly messages = $derived([...(this.thread?.messages ?? []), ...this.outbox.filter((p) => p.chatId === this.openId).map(pendingBubble)]);
  /** Messages keys can act on. */
  readonly #targets = $derived((this.thread?.messages ?? []).filter((m) => !m.event && !m.deleted));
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
      // Early versions saved the number alone, and had only Teams.
      const saved = read(ACCOUNT_KEY)?.replace(/^\d+$/, "teams:$&");
      const pick = this.accounts.find((a) => a.id === saved) ?? this.accounts.find((a) => a.connected) ?? this.accounts[0];
      this.accountId = pick?.id ?? null;
    }
    if (this.account?.connected) await this.#begin();
  }

  /** What's on disk, then what's new. */
  async #begin() {
    const id = this.accountId!;
    const heard = this.#liveHeard;
    // A change announced while the answer was on its way is the newer of the two.
    chatApi.live(id).then((s) => { if (heard === this.#liveHeard) this.liveStatus({ accountId: id, ...s }); }, () => {});
    try {
      const { chats, drafts, outbox } = await chatApi.start(id);
      if (id !== this.accountId) return;
      this.#setChats(chats);
      this.drafts = drafts;
      this.outbox = outbox;
      this.cursorId = this.inbox[0]?.id ?? null;
      this.listed = chats.length > 0;
    } catch (e) {
      if (id === this.accountId) this.error = String(e);
    }
    await this.refresh();
  }

  async connect() {
    const id = this.accountId;
    if (id === null) return;
    this.error = null;
    await chatApi.connect(id);
    await this.init();
  }

  switchAccount(id: AccountId) {
    if (id === this.accountId) return;
    this.flushDrafts();
    clearTimeout(this.#dwellTimer);
    this.accountId = id;
    write(ACCOUNT_KEY, id);
    this.chats = [];
    this.listed = false;
    this.moreChats = null;
    this.live = { state: "off", detail: null };
    this.loaded = {};
    this.drafts = {};
    this.outbox = [];
    this.openId = this.cursorId = this.messageId = this.reactingTo = null;
    this.editing = null;
    this.error = null;
    this.newFrom = null;
    this.view = "inbox";
    this.undoable = null;
    this.#refreshing = null;
    if (this.account?.connected) this.#begin();
  }

  /** The window came to the front. */
  refocus() {
    if (!this.account?.connected) return;
    this.#wake();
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
      const [list] = await Promise.all([chatApi.refresh(id), openId ? this.#sync(id, openId) : null]);
      if (id !== this.accountId) return;
      this.#take(list);
      if (!this.current && !this.openId) this.cursorId = this.visible[0]?.id ?? null;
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

  #take(list: ChatListing) {
    this.#setChats(list.chats);
    this.moreChats = list.next;
  }

  #setChats(chats: Chat[]) {
    this.chats = latestFirst(chats);
    this.#wake();
  }

  /** Brings back the snoozed chats that are due, here: Rust says the same when it's next asked. */
  #wake() {
    clearTimeout(this.#wakeTimer);
    const now = Date.now();
    const due = (c: Chat) => c.done && c.wakeAt !== null && c.wakeAt <= now;
    if (this.chats.some(due)) this.chats = latestFirst(this.chats.map((c) => (due(c) ? { ...c, done: false } : c)));
    const next = Math.min(...this.chats.flatMap((c) => (c.done && c.wakeAt !== null ? [c.wakeAt] : [])));
    if (next < Infinity) this.#wakeTimer = setTimeout(() => this.#wake(), Math.min(next - now + 50, WAKE_CHECK_MS));
  }

  async loadMoreChats() {
    const id = this.accountId;
    const next = this.moreChats;
    if (id === null || !next) return;
    this.moreChats = null;
    try {
      const list = await chatApi.more(id, next);
      if (id === this.accountId) this.#take(list);
    } catch (e) {
      if (id !== this.accountId) return;
      this.moreChats = next;
      this.#fail(String(e));
    }
  }

  liveStatus({ accountId, state, detail }: LiveStatus & { accountId: AccountId }) {
    if (accountId !== this.accountId) return;
    this.#liveHeard++;
    this.live = { state, detail };
  }

  /** Something arrived, and is on disk. */
  arrived({ accountId, chats, changed }: LiveChange) {
    if (accountId !== this.accountId) return;
    const now = new Map(chats.map((c) => [c.id, c]));
    this.#setChats([...chats, ...this.chats.filter((c) => !now.has(c.id))]);
    this.listed = true;
    this.#arriving = this.#arriving.then(async () => {
      for (const id of changed) {
        const have = this.loaded[id];
        if (accountId !== this.accountId || !have) continue;
        const fresh = await chatApi.cached(accountId, id, { from: have.messages[0]?.createdAt }).catch(() => null);
        if (fresh && accountId === this.accountId) this.#setLoaded(id, fresh);
      }
      // Watching it arrive: no line to say it's new.
      if (accountId === this.accountId) this.#readOpen(true);
    });
  }

  #setLoaded(chatId: string, l: Loaded) {
    this.loaded = { ...this.loaded, [chatId]: l };
  }

  async #sync(accountId: AccountId, chatId: string) {
    const fresh = await chatApi.sync(accountId, chatId, this.loaded[chatId]?.messages[0]?.createdAt ?? null);
    if (accountId === this.accountId) this.#setLoaded(chatId, fresh);
  }

  /**
   * Shows a chat from disk at once. `skim`: passing by with j or k, so it isn't read or asked
   * about yet. `at`: goes to that message.
   */
  async openChat(chatId: string, { skim = false, at = null }: { skim?: boolean; at?: string | null } = {}) {
    const id = this.accountId;
    if (id === null) return;
    clearTimeout(this.#dwellTimer);
    this.cursorId = chatId;
    if (this.openId !== chatId) {
      this.openId = chatId;
      this.messageId = this.reactingTo = null;
      this.editing = null;
      this.newFrom = null;
      this.#noteNew();
    }
    if (at && !this.loaded[chatId]?.messages.some((m) => m.id === at)) {
      const reaching = await chatApi.cached(id, chatId, { around: at }).catch(() => null);
      if (id !== this.accountId) return;
      if (reaching?.messages.length) this.#setLoaded(chatId, reaching);
      if (this.openId !== chatId) return;
    }
    if (at) this.messageId = at;
    if (!this.loaded[chatId]) {
      const cached = await chatApi.cached(id, chatId).catch(() => null);
      if (id !== this.accountId) return;
      // Nothing on disk isn't "no messages": the first look at Teams says.
      if (cached?.messages.length && !this.loaded[chatId]) this.#setLoaded(chatId, cached);
      if (this.openId !== chatId) return;
    }
    if (skim) this.#dwellTimer = setTimeout(() => this.#arrive(id, chatId), DWELL_MS);
    else await this.#arrive(id, chatId);
  }

  async #arrive(id: AccountId, chatId: string) {
    this.#readOpen();
    try {
      await this.#sync(id, chatId);
      if (id !== this.accountId || this.openId !== chatId) return;
      this.error = null;
      this.#readOpen();
    } catch (e) {
      if (id === this.accountId && this.openId === chatId) this.error = String(e);
    }
  }

  closeChat() {
    clearTimeout(this.#dwellTimer);
    this.openId = this.messageId = this.reactingTo = null;
    this.editing = null;
    this.newFrom = null;
  }

  async loadOlder() {
    const id = this.accountId;
    const chatId = this.openId;
    const first = this.thread?.messages[0];
    if (id === null || !chatId || !first || !this.thread?.more || this.loadingOlder) return;
    this.loadingOlder = true;
    try {
      const page = await chatApi.older(id, chatId, { id: first.id, at: first.createdAt });
      const have = this.loaded[chatId];
      // Started over from the top meanwhile: this page no longer joins up.
      if (id === this.accountId && have?.messages[0]?.id === first.id) this.#setLoaded(chatId, { messages: [...page.messages, ...have.messages], more: page.more });
    } catch (e) {
      this.#fail(String(e));
    } finally {
      this.loadingOlder = false;
    }
  }

  /** Marks the open chat read, if you're looking at it and its messages are on screen. */
  #readOpen(watching = false) {
    const c = this.open;
    if (!c?.unread || !this.loaded[c.id] || !document.hasFocus()) return;
    if (!watching) this.#noteNew();
    this.#mark(c, false);
  }

  /** Remembers where the open chat was read to, before it's marked read. */
  #noteNew() {
    if (this.open?.unread) this.newFrom = this.open.readAt;
  }

  #mark(c: Chat, unread: boolean) {
    const last = Date.parse(c.lastAt);
    this.#patchChat(c.id, { unread, readAt: unread ? last - 1 : last });
    chatApi.mark(this.accountId!, c.id, unread).catch((e) => {
      this.#patchChat(c.id, { unread: !unread, readAt: c.readAt });
      this.#fail(`Couldn't mark the chat ${unread ? "unread" : "read"}: ${e}`);
    });
  }

  toggleUnread() {
    const c = this.current;
    if (!c) return;
    const unread = !c.unread;
    // Still open, it would be read again the next time you come back to the window.
    if (unread && this.openId === c.id) this.closeChat();
    this.#mark(c, unread);
  }

  /** m: no notifications from this chat, or again. */
  toggleMute(c = this.current) {
    if (!c) return;
    const put = (muted: boolean) => {
      this.#patchChat(c.id, { muted });
      chatApi.mute(this.accountId!, c.id, muted).catch((e) => {
        this.#patchChat(c.id, { muted: !muted });
        this.#fail(String(e));
      });
    };
    put(!c.muted);
    this.#undo(c.muted ? "Notifications on" : "Muted. You'll only hear when someone names you", () => put(c.muted));
  }

  #patchChat(chatId: string, change: Partial<Chat>) {
    this.chats = this.chats.map((c) => (c.id === chatId ? { ...c, ...change } : c));
  }

  #patchMessage(chatId: string, messageId: string, change: (m: ChatMessage) => ChatMessage) {
    const have = this.loaded[chatId];
    if (have) this.#setLoaded(chatId, { ...have, messages: have.messages.map((m) => (m.id === messageId ? change(m) : m)) });
  }

  // ---------- inbox and done ----------

  setView(view: View) {
    if (this.view === view) return;
    this.view = view;
    this.closeChat();
    this.cursorId = this.visible[0]?.id ?? null;
  }

  /** e: the chat goes to Done until somebody writes in it; from Done, back to the inbox. */
  toggleDone(c = this.current) {
    if (c) this.#move(c, !c.done, null, c.done ? "Back in the inbox" : "Done");
  }

  /** h: Done until then, or until somebody writes in it. */
  snooze(until: Date) {
    this.overlay = null;
    const c = this.current;
    if (c) this.#move(c, true, until.getTime(), `Snoozed until ${formatSendAt(until.toISOString())}`);
  }

  /** Between the inbox and Done, the next chat taking its place. */
  #move(c: Chat, done: boolean, wakeAt: number | null, said: string) {
    const list = this.visible;
    const at = list.findIndex((x) => x.id === c.id);
    const wasOpen = this.openId === c.id;
    this.#put(c.id, done, wakeAt);
    // Dealt with is read, in Teams too. A snoozed one comes back as it was.
    const read = done && wakeAt === null && c.unread;
    if (read) this.#mark(c, false);
    if (!this.visible.some((x) => x.id === c.id)) {
      const next = list[at + 1] ?? list[at - 1] ?? null;
      if (this.cursorId === c.id) this.cursorId = next?.id ?? null;
      // Like mail: with a chat open, the next one takes its place.
      if (wasOpen && next) this.openChat(next.id, { skim: true });
      else if (wasOpen) this.closeChat();
    }
    this.#undo(said, () => {
      this.#put(c.id, c.done, c.wakeAt);
      if (read) this.#mark(c, true);
      if (!this.visible.some((x) => x.id === c.id)) return;
      if (wasOpen) this.openChat(c.id);
      else this.cursorId = c.id;
    });
  }

  #put(chatId: string, done: boolean, wakeAt: number | null) {
    const accountId = this.accountId!;
    const was = this.chats.find((c) => c.id === chatId);
    const show = (change: Partial<Chat>) => this.#setChats(this.chats.map((c) => (c.id === chatId ? { ...c, ...change } : c)));
    show({ done, wakeAt });
    const told = done && wakeAt !== null ? chatApi.snooze(accountId, chatId, wakeAt) : chatApi.done(accountId, chatId, done);
    told.catch((e) => {
      if (accountId === this.accountId && was) show({ done: was.done, wakeAt: was.wakeAt });
      this.#fail(String(e));
    });
  }

  // ---------- writing ----------

  draft(chatId: string): Draft {
    return this.drafts[chatId] ?? emptyDraft();
  }

  setDraft(chatId: string, change: Partial<Draft>) {
    this.drafts[chatId] = { ...this.draft(chatId), ...change };
    clearTimeout(this.#draftTimers.get(chatId));
    this.#draftTimers.set(chatId, setTimeout(() => this.#saveDraft(chatId), SAVE_DRAFT_MS));
  }

  #saveDraft(chatId: string) {
    clearTimeout(this.#draftTimers.get(chatId));
    if (!this.#draftTimers.delete(chatId)) return;
    const d = this.draft(chatId);
    chatApi.draft(this.accountId!, chatId, isEmptyDraft(d) ? null : $state.snapshot(d)).catch((e) => this.#fail(`Couldn't save what you're writing: ${e}`));
  }

  /** Before the window goes away. */
  flushDrafts() {
    for (const id of [...this.#draftTimers.keys()]) this.#saveDraft(id);
  }

  /** Sends to the open chat: shown at once, and queued on disk so it goes even if the window closes. */
  send(out: Outgoing) {
    const id = this.accountId;
    const chatId = this.openId;
    if (id === null || !chatId) return;
    // Queueing it clears the saved draft; a save still waiting would bring that back.
    clearTimeout(this.#draftTimers.get(chatId));
    this.#draftTimers.delete(chatId);
    this.drafts[chatId] = emptyDraft();
    this.messageId = this.newFrom = null;
    const p: Pending = { id: crypto.randomUUID(), chatId, at: Date.now(), state: "queued", error: null, out };
    this.outbox = [...this.outbox, p];
    this.#queueing = this.#queueing.then(() => chatApi.send(id, chatId, p.id, out)).catch((e) => this.sent({ accountId: id, chatId, id: p.id, error: String(e) }));
  }

  /** Teams took a message, or didn't. */
  sent(s: Sent) {
    if (s.accountId !== this.accountId) return;
    const p = this.outbox.find((x) => x.id === s.id);
    if (!s.message) {
      this.#patchPending(s.id, { state: "failed", error: s.error ?? null });
      this.#fail(`Not sent: ${s.error}`);
      return;
    }
    const m = s.message;
    this.outbox = this.outbox.filter((x) => x.id !== s.id);
    const have = this.loaded[s.chatId];
    // A reload may have brought it already. A chat not looked at yet loads whole when it is.
    if (have) this.#setLoaded(s.chatId, { ...have, messages: [...have.messages.filter((x) => x.id !== m.id), m] });
    this.#patchChat(s.chatId, { preview: p?.out.text.replace(/\s+/g, " ").trim() || "Picture", previewMine: true, previewEvent: false, previewFrom: null, lastAt: m.createdAt, unread: false });
    this.chats = latestFirst(this.chats);
  }

  #patchPending(id: string, change: Partial<Pending>) {
    this.outbox = this.outbox.map((p) => (p.id === id ? { ...p, ...change } : p));
  }

  retry(id: string) {
    const p = this.outbox.find((x) => x.id === id);
    if (p?.state !== "failed" || this.accountId === null) return;
    const accountId = this.accountId;
    this.#patchPending(id, { state: "queued", error: null });
    chatApi
      .retry(accountId, id)
      .then((found) => (found ? undefined : chatApi.send(accountId, p.chatId, id, p.out)))
      .catch((e) => this.sent({ accountId, chatId: p.chatId, id, error: String(e) }));
  }

  discard(id: string) {
    this.outbox = this.outbox.filter((p) => p.id !== id);
    if (this.accountId !== null) chatApi.discard(this.accountId, id).catch((e) => this.#fail(String(e)));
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
      this.#fail(`Couldn't save the edit: ${e}`);
    }
  }

  async remove(m: ChatMessage) {
    const chatId = this.openId;
    const id = this.accountId;
    if (!chatId || id === null || !m.mine) return;
    this.#patchMessage(chatId, m.id, (x) => ({ ...x, deleted: true }));
    try {
      await chatApi.delete(id, chatId, m.id, false);
      this.#undo("Message deleted", async () => {
        try {
          await chatApi.delete(id, chatId, m.id, true);
          this.#patchMessage(chatId, m.id, () => m);
        } catch (e) {
          this.#fail(`Couldn't bring it back: ${e}`);
        }
      });
    } catch (e) {
      this.#patchMessage(chatId, m.id, () => m);
      this.#fail(`Couldn't delete it: ${e}`);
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
      this.#fail(`Couldn't react: ${e}`);
    }
  }

  quote(m: ChatMessage) {
    if (!this.openId) return;
    this.editing = null;
    const quote: Quote = { messageId: m.id, from: m.mine ? "You" : m.fromName, preview: plainText(m.html) };
    this.setDraft(this.openId, { quote });
  }

  startEdit(m: ChatMessage) {
    if (!m.mine) return;
    if (m.editText === null) this.#fail(`This message has formatting or pictures PeetMail can't edit. Edit it in ${this.service}.`);
    else this.editing = m;
  }

  /** Starts a chat, or opens the one there is with that person. */
  async create(people: Person[], topic: string | null) {
    const id = this.accountId!;
    const made = await chatApi.create(id, people, topic);
    if (id !== this.accountId) return;
    if (!this.chats.some((c) => c.id === made.id)) this.chats = latestFirst([made, ...this.chats]);
    // It's open now, and its messages follow. Waiting for them here would put the cursor in the
    // message box late, out of whatever is being typed in by then.
    void this.goTo(made.id);
  }

  /** Opens a chat wherever it is, with the list showing the half it's in. */
  async goTo(chatId: string, at: string | null = null) {
    this.overlay = null;
    this.view = this.chats.find((c) => c.id === chatId)?.done ? "done" : "inbox";
    await this.openChat(chatId, { at });
  }

  /** Messages on this PC with these words. */
  search(words: string): Promise<Hit[]> {
    // One letter starts half the words there are.
    return words.length > 1 ? chatApi.search(this.accountId!, words) : Promise.resolve([]);
  }

  // ---------- moving ----------

  /** With a chat open the next one opens, as in mail's reader; otherwise only the highlight moves. */
  moveCursor(by: number) {
    const list = this.visible;
    if (!list.length) return;
    const i = list.findIndex((c) => c.id === this.cursorId);
    const next = list[Math.max(0, Math.min(list.length - 1, i < 0 ? 0 : i + by))].id;
    if (this.openId && next !== this.openId) this.openChat(next, { skim: true });
    else this.cursorId = next;
  }

  moveMessage(by: number) {
    const list = this.#targets;
    const i = list.findIndex((m) => m.id === this.target?.id);
    // The first press marks the last message, which the keys act on already.
    if (i >= 0) this.messageId = list[this.messageId === null ? i : Math.max(0, Math.min(list.length - 1, i + by))].id;
  }

  // ---------- messages at the bottom ----------

  show(t: NonNullable<ChatStore["toast"]>) {
    clearTimeout(this.#toastTimer);
    this.toast = t;
    this.#toastTimer = setTimeout(() => (this.toast = null), 6000);
  }

  #fail(text: string) {
    this.show({ text, error: true });
  }

  #undo(text: string, run: () => void) {
    this.undoable = run;
    this.show({ text, undo: true });
  }

  undo() {
    const run = this.undoable;
    this.undoable = null;
    if (this.toast?.undo) this.toast = null;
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
