// The chat window's state. What it shows comes from chat.db through Rust (local queries), so
// nothing waits on the network; the service brings that up to date behind it.
//
// Every connected account's chats are here, in one list. Hiding an account only leaves them out
// of view, and stops the window asking its service for anything.
//
// Never reload on a timer (src-tauri/src/chat/teams/mod.rs says why). `refresh` runs because the
// user did something: opened the window, came back to it, opened a chat, pressed Ctrl+R. Rust
// also says when something has arrived (`arrived`): Teams with a sync server, WhatsApp always.
import { chatVisibility } from "./accounts.svelte";
import {
  chatApi,
  dotOf,
  emptyDraft,
  fromKey,
  isEmptyDraft,
  keyOf,
  labelOf,
  latestFirst,
  ofAccount,
  pendingBubble,
  toggleReaction,
  serviceOf,
  type AccountChat,
  type AccountId,
  type Chat,
  type ChatAccount,
  type ChatKey,
  type ChatListing,
  type ChatMessage,
  type Draft,
  type Hit,
  type LinkEvent,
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

/** Clicking in and out of the window doesn't ask Teams again within this. */
const REFOCUS_MS = 15_000;
/** Going past a chat with j or k doesn't read it, or ask Teams about it. */
const DWELL_MS = 700;
const SAVE_DRAFT_MS = 400;
const HITS = 20;
/** Timers don't count time asleep, and can't be set further than weeks ahead. */
const WAKE_CHECK_MS = 60_000;

/** How it's going with one account. */
type Feed = {
  /** There's something to show: chats from disk, or the first answer from the service. */
  listed: boolean;
  loading: boolean;
  error: string | null;
  /** Where its older chats are, if there are any. */
  more: string | null;
  live: LiveStatus;
};
const newFeed = (): Feed => ({ listed: false, loading: false, error: null, more: null, live: { state: "off", detail: null } });
/** What the refresh button shows for several accounts: what needs seeing to first. */
const WORST: LiveStatus["state"][] = ["problem", "connecting", "live", "leaving", "off"];

class ChatStore {
  accounts = $state<ChatAccount[] | null>(null);
  /** Every connected account's chats, latest first. */
  chats = $state.raw<Chat[]>([]);
  /** One for each connected account. */
  feeds = $state.raw<Record<AccountId, Feed>>({});
  /** The account being given access to, or about to be. */
  connecting = $state<AccountId | null>(null);
  /** The phone being unlinked, while the user is asked. */
  unlinking = $state<AccountId | null>(null);
  toast = $state<{ text: string; undo?: boolean; error?: boolean } | null>(null);
  overlay = $state<"new" | "help" | "jump" | "snooze" | "link" | "unlink" | "delete" | null>(null);
  /** Linking a phone: the code to scan, or what went wrong. Null until either. */
  link = $state.raw<{ state: "code"; size: number; path: string } | { state: "failed"; error: string } | null>(null);
  /** The message whose deletion can't be undone, while the user is asked. */
  deleting = $state.raw<ChatMessage | null>(null);
  view = $state<View>("inbox");
  /** The highlighted chat (j/k), and the open one. */
  cursorKey = $state<ChatKey | null>(null);
  openKey = $state<ChatKey | null>(null);
  loaded = $state.raw<Record<ChatKey, Loaded>>({});
  outbox = $state.raw<Pending[]>([]);
  /** Where the open chat had been read to when it was opened: what's after it is new. */
  newFrom = $state<number | null>(null);
  loadingOlder = $state(false);
  /** The message keys act on; null means the last one. */
  messageId = $state<string | null>(null);
  reactingTo = $state<string | null>(null);
  editing = $state<ChatMessage | null>(null);
  /** The message whose file is being fetched. */
  fetching = $state<string | null>(null);
  drafts = $state<Record<ChatKey, Draft>>({});
  /** What z takes back: the last thing done, whether or not its message still shows. */
  undoable = $state.raw<(() => void) | null>(null);

  #linking: number | null = null;
  /** How often each account's live status was announced. */
  #liveHeard = new Map<AccountId, number>();
  #refreshing = new Map<AccountId, Promise<void>>();
  #refreshedAt = new Map<AccountId, number>();
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  #dwellTimer: ReturnType<typeof setTimeout> | undefined;
  /** The open chat, while it's only being passed by: it isn't read yet. */
  #passing: ChatKey | null = null;
  #wakeTimer: ReturnType<typeof setTimeout> | undefined;
  #draftTimers = new Map<ChatKey, ReturnType<typeof setTimeout>>();
  /** Queueing goes one at a time, so two quick messages arrive in the order they were written. */
  #queueing: Promise<void> = Promise.resolve();
  /** So does reading what arrived back from disk: the last read is the latest. */
  #arriving: Promise<void> = Promise.resolve();

  /** Accounts with chats to show, and those of them that aren't hidden. */
  readonly connected = $derived((this.accounts ?? []).filter((a) => a.connected));
  readonly shown = $derived(this.connected.filter((a) => !chatVisibility.isHidden(a.id)));
  readonly #shownIds = $derived(new Set(this.shown.map((a) => a.id)));
  readonly shownChats = $derived(this.chats.filter((c) => this.#shownIds.has(c.accountId)));
  readonly #feedsShown = $derived(this.shown.flatMap((a) => (this.feeds[a.id] ? [{ account: a, ...this.feeds[a.id] }] : [])));
  readonly listed = $derived(this.shownChats.length > 0 || this.#feedsShown.every((f) => f.listed));
  readonly loading = $derived(this.#feedsShown.some((f) => f.loading));
  readonly moreChats = $derived(this.#feedsShown.some((f) => f.more));
  readonly errors = $derived(this.#feedsShown.flatMap((f) => (f.error ? [{ accountId: f.account.id, text: f.error }] : [])));
  /** Whether messages arrive by themselves, for each account shown. */
  readonly live = $derived(this.#feedsShown.map((f) => ({ account: f.account, ...f.live })));
  readonly liveState = $derived(WORST.find((s) => this.live.some((l) => l.state === s)) ?? "off");
  /** Inbox chats with something new, in each account, hidden or not. */
  readonly unread = $derived.by(() => {
    const n: Record<AccountId, number> = {};
    for (const c of this.chats) if (c.unread && !c.done) n[c.accountId] = (n[c.accountId] ?? 0) + 1;
    return n;
  });
  readonly inbox = $derived(this.shownChats.filter((c) => !c.done));
  /** Snoozed ones first, soonest back on top. */
  readonly done = $derived.by(() => {
    const snoozed = this.shownChats.filter((c) => c.done && c.wakeAt !== null).sort((a, b) => a.wakeAt! - b.wakeAt!);
    return [...snoozed, ...this.shownChats.filter((c) => c.done && c.wakeAt === null)];
  });
  readonly visible = $derived(this.view === "done" ? this.done : this.inbox);
  readonly open = $derived(this.chats.find((c) => c.key === this.openKey) ?? null);
  /** The service the open chat is at. */
  readonly service = $derived(serviceOf(this.openKey ? fromKey(this.openKey).accountId : "teams:0"));
  readonly current = $derived(this.visible.find((c) => c.key === this.cursorKey) ?? null);
  readonly thread = $derived(this.openKey ? this.loaded[this.openKey] : undefined);
  readonly messages = $derived([...(this.thread?.messages ?? []), ...this.outbox.filter((p) => p.chat === this.openKey).map(pendingBubble)]);
  /** Messages keys can act on. */
  readonly #targets = $derived((this.thread?.messages ?? []).filter((m) => !m.event && !m.deleted));
  readonly target = $derived(this.#targets.find((m) => m.id === this.messageId) ?? this.#targets.at(-1) ?? null);

  labelOf(id: AccountId) {
    return labelOf(this.accounts ?? [], id);
  }
  dotOf(id: AccountId) {
    return dotOf(this.accounts ?? [], id);
  }

  async init() {
    const wanted = await chatApi.wanted().catch(() => null);
    if (wanted) this.#unhide(wanted);
    await this.#reload();
  }

  /** The accounts as they are now: what's gone is forgotten, and what's new shows. */
  async #reload() {
    try {
      this.accounts = await chatApi.accounts();
    } catch (e) {
      this.accounts ??= [];
      return this.#fail(String(e));
    }
    const ids = this.connected.map((a) => a.id);
    for (const id of Object.keys(this.feeds) as AccountId[]) if (!ids.includes(id)) this.#forget(id);
    // The numbers accounts go by can be used again, and hiding was about the old one.
    if (chatVisibility.among(ids).length < chatVisibility.hidden.length) chatVisibility.set(chatVisibility.among(ids));
    if (ids.length && !this.shown.length) chatVisibility.set([]);
    const fresh = ids.filter((id) => !this.feeds[id]);
    await Promise.all(fresh.map((id) => this.#begin(id)));
    this.#settle();
    await this.refresh(fresh.filter((id) => this.#shownIds.has(id)));
  }

  /** What's on disk. */
  async #begin(id: AccountId) {
    this.feeds = { ...this.feeds, [id]: newFeed() };
    const heard = this.#liveHeard.get(id);
    // A change announced while the answer was on its way is the newer of the two.
    chatApi.live(id).then((s) => { if (heard === this.#liveHeard.get(id)) this.liveStatus({ accountId: id, ...s }); }, () => {});
    try {
      const { chats, drafts, outbox } = await chatApi.start(id);
      if (!this.feeds[id]) return;
      this.#setChats(id, chats);
      this.drafts = { ...this.drafts, ...Object.fromEntries(Object.entries(drafts).map(([chatId, d]) => [keyOf(id, chatId), d])) };
      this.outbox = [...this.outbox, ...outbox.map(({ chatId, ...p }) => ({ ...p, chat: keyOf(id, chatId) }))];
      this.#feed(id, { listed: chats.length > 0 });
    } catch (e) {
      this.#feed(id, { error: String(e) });
    }
  }

  /** Changes what's known of an account, unless it has gone. */
  #feed(id: AccountId, change: Partial<Feed>) {
    const have = this.feeds[id];
    if (have) this.feeds = { ...this.feeds, [id]: { ...have, ...change } };
  }

  /** An account that's gone, or no longer connected. */
  #forget(id: AccountId) {
    const other = (key: string) => fromKey(key as ChatKey).accountId !== id;
    const without = <T>(all: Record<string, T>) => Object.fromEntries(Object.entries(all).filter(([key]) => other(key)));
    if (this.openKey && !other(this.openKey)) this.closeChat();
    for (const [key, timer] of this.#draftTimers) if (!other(key)) (clearTimeout(timer), this.#draftTimers.delete(key));
    this.feeds = Object.fromEntries(Object.entries(this.feeds).filter(([x]) => x !== id));
    this.chats = this.chats.filter((c) => c.accountId !== id);
    this.loaded = without(this.loaded);
    this.drafts = without(this.drafts);
    this.outbox = this.outbox.filter((p) => other(p.chat));
    this.#refreshing.delete(id);
    this.#refreshedAt.delete(id);
    this.undoable = null;
  }

  /** Gives PeetMail access to an account's chats. */
  async connect(id: AccountId) {
    await chatApi.connect(id);
    this.connecting = null;
    this.#unhide(id);
    await this.#reload();
  }

  /** Tries again after the service stopped listening to us. A phone that let go is linked anew. */
  async reconnect(id: AccountId) {
    try {
      this.accounts = await chatApi.accounts();
      if (this.accounts.find((a) => a.id === id)?.unlinked) this.overlay = "link";
      else await chatApi.connect(id);
    } catch (e) {
      this.#fail(String(e));
    }
  }

  // ---------- linking a phone ----------

  async startLink() {
    this.link = null;
    this.#linking = null;
    try {
      const id = await chatApi.linkWhatsApp();
      this.#linking = id;
      // Closed before the answer came.
      if (this.overlay !== "link") this.cancelLink();
    } catch (e) {
      this.link = { state: "failed", error: String(e) };
    }
  }

  /** The dialog closed. */
  cancelLink() {
    if (this.#linking !== null) chatApi.cancelWhatsApp().catch(() => {});
    this.#linking = this.link = null;
  }

  async linked(e: LinkEvent) {
    // The first event can beat the id here.
    const waiting = this.overlay === "link" && (this.#linking === null || e.id === this.#linking);
    if (e.state !== "done") {
      if (waiting) this.link = e;
      return;
    }
    // One given up as the phone said yes is linked all the same.
    if (waiting) this.overlay = this.#linking = this.link = null;
    this.#unhide(e.accountId);
    // The same phone linked again is a new account in place of the old one.
    await this.#reload();
  }

  askUnlink(id: AccountId) {
    this.unlinking = id;
    this.overlay = "unlink";
  }

  async unlink(forget: boolean) {
    const id = this.unlinking;
    this.overlay = this.unlinking = null;
    if (id === null) return;
    try {
      const left = await chatApi.unlinkWhatsApp(id, forget);
      await this.#reload();
      this.show({ text: left ?? "Your phone is no longer linked", error: !!left });
    } catch (e) {
      this.#fail(String(e));
    }
  }

  // ---------- accounts ----------

  /** Hides an account's chats, or shows them again. */
  toggleAccount(id: AccountId) {
    if (!chatVisibility.toggle(id, this.connected.map((a) => a.id))) return this.show({ text: "At least one account stays visible" });
    this.#seen();
  }

  /** a: the next account by itself; after the last one, all of them. */
  nextAccount() {
    const ids = this.connected.map((a) => a.id);
    const only = ids[this.shown.length === 1 ? ids.indexOf(this.shown[0].id) + 1 : 0];
    chatVisibility.set(only ? ids.filter((id) => id !== only) : []);
    this.#seen();
    this.show({ text: only ? `Only ${this.labelOf(only)}` : "All accounts" });
  }

  /** A notification was clicked while the window was open. */
  async showWanted() {
    const id = await chatApi.wanted().catch(() => null);
    if (!id || !this.feeds[id]) return;
    this.#unhide(id);
    this.setView("inbox");
    this.#seen();
  }

  #unhide(id: AccountId) {
    if (chatVisibility.isHidden(id)) chatVisibility.set(chatVisibility.hidden.filter((x) => x !== id));
  }

  /** After other accounts show: closes what can't be seen any more, and catches up. */
  #seen() {
    if (this.openKey && !this.#shownIds.has(fromKey(this.openKey).accountId)) this.closeChat();
    this.#settle();
    this.refresh(this.#stale());
  }

  /** Puts the highlight on a chat that's there. */
  #settle() {
    if (!this.current) this.cursorKey = this.openKey ?? this.visible[0]?.key ?? null;
  }

  /** Accounts on screen that weren't asked for a while. */
  #stale(): AccountId[] {
    return this.shown.map((a) => a.id).filter((id) => Date.now() - (this.#refreshedAt.get(id) ?? 0) > REFOCUS_MS);
  }

  /** Shows what connecting an account takes. */
  askConnect(id: AccountId) {
    this.closeChat();
    this.connecting = id;
  }

  /** The window came to the front. */
  refocus() {
    if (!this.connected.length) return;
    this.#wake();
    const stale = this.#stale();
    this.refresh(stale);
    // An account being asked marks it read once its answer is here.
    if (!this.open || !stale.includes(this.open.accountId)) this.#readOpen();
  }

  /** Reloads the list and the open chat, for the accounts on screen. Calls while one is running share it. */
  async refresh(ids: AccountId[] = this.shown.map((a) => a.id)): Promise<void> {
    await Promise.all(
      ids.map((id) => {
        let running = this.#refreshing.get(id);
        if (!running) {
          running = this.#refresh(id).finally(() => this.#refreshing.get(id) === running && this.#refreshing.delete(id));
          this.#refreshing.set(id, running);
        }
        return running;
      }),
    );
  }

  async #refresh(id: AccountId) {
    this.#feed(id, { loading: true });
    this.#refreshedAt.set(id, Date.now());
    try {
      const open = this.openKey && fromKey(this.openKey).accountId === id ? this.openKey : null;
      const [list] = await Promise.all([chatApi.refresh(id), open ? this.#sync(open) : null]);
      if (!this.feeds[id]) return;
      this.#take(id, list);
      this.#feed(id, { error: null });
      if (!this.openKey) this.#settle();
      this.#readOpen();
    } catch (e) {
      this.#feed(id, { error: String(e) });
    } finally {
      this.#feed(id, { listed: true, loading: false });
    }
  }

  #take(id: AccountId, list: ChatListing) {
    this.#setChats(id, list.chats);
    this.#feed(id, { more: list.next });
  }

  /** All of an account's chats, as they are now. */
  #setChats(id: AccountId, chats: AccountChat[]) {
    this.#sort([...this.chats.filter((c) => c.accountId !== id), ...ofAccount(id, chats)]);
  }

  #sort(chats: Chat[]) {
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
    await Promise.all(
      this.shown.map(async ({ id }) => {
        const next = this.feeds[id]?.more;
        if (!next) return;
        this.#feed(id, { more: null });
        try {
          const list = await chatApi.more(id, next);
          if (this.feeds[id]) this.#take(id, list);
        } catch (e) {
          this.#feed(id, { more: next });
          this.#fail(String(e));
        }
      }),
    );
  }

  liveStatus({ accountId, state, detail }: LiveStatus & { accountId: AccountId }) {
    this.#liveHeard.set(accountId, (this.#liveHeard.get(accountId) ?? 0) + 1);
    this.#feed(accountId, { live: { state, detail } });
  }

  /** Something arrived, and is on disk. */
  arrived({ accountId, chats, changed }: LiveChange) {
    if (!this.feeds[accountId]) return;
    const now = new Set(chats.map((c) => c.id));
    const { whole } = serviceOf(accountId);
    this.#setChats(accountId, whole ? chats : [...chats, ...this.chats.filter((c) => c.accountId === accountId && !now.has(c.id))]);
    this.#feed(accountId, { listed: true });
    const open = this.openKey && fromKey(this.openKey);
    if (whole && open && open.accountId === accountId && !now.has(open.chatId)) void this.#follow(accountId, open.chatId);
    if (this.cursorKey && !this.chats.some((c) => c.key === this.cursorKey)) this.cursorKey = this.openKey ?? this.visible[0]?.key ?? null;
    this.#arriving = this.#arriving.then(async () => {
      for (const id of changed) {
        const key = keyOf(accountId, id);
        const have = this.loaded[key];
        if (!have) continue;
        const fresh = await chatApi.cached(accountId, id, { from: have.messages[0]?.createdAt }).catch(() => null);
        if (fresh && this.feeds[accountId]) this.#setLoaded(key, fresh);
      }
      // Watching it arrive: no line to say it's new.
      this.#readOpen(true);
    });
  }

  /** The open chat has gone from the list: goes along to its new id, with what's being written. */
  async #follow(accountId: AccountId, chatId: string) {
    const was = keyOf(accountId, chatId);
    const now = keyOf(accountId, await chatApi.whatsAppChat(accountId, chatId).catch(() => chatId));
    if (!this.feeds[accountId]) return;
    if (now !== was) {
      this.outbox = this.outbox.map((p) => (p.chat === was ? { ...p, chat: now } : p));
      const { [was]: draft, ...others } = this.drafts;
      this.drafts = others;
      if (draft && !isEmptyDraft(draft)) this.setDraft(now, draft);
    }
    clearTimeout(this.#draftTimers.get(was));
    this.#draftTimers.delete(was);
    if (this.openKey !== was) return;
    if (now !== was && this.chats.some((c) => c.key === now)) await this.openChat(now);
    else this.closeChat();
  }

  #setLoaded(key: ChatKey, l: Loaded) {
    this.loaded = { ...this.loaded, [key]: l };
  }

  async #sync(key: ChatKey) {
    const { accountId, chatId } = fromKey(key);
    const fresh = await chatApi.sync(accountId, chatId, this.loaded[key]?.messages[0]?.createdAt ?? null);
    if (this.feeds[accountId]) this.#setLoaded(key, fresh);
  }

  /**
   * Shows a chat from disk at once. `skim`: passing by with j or k, so it isn't read or asked
   * about yet. `at`: goes to that message.
   */
  async openChat(key: ChatKey, { skim = false, at = null }: { skim?: boolean; at?: string | null } = {}) {
    const { accountId, chatId } = fromKey(key);
    clearTimeout(this.#dwellTimer);
    this.#passing = skim ? key : null;
    this.cursorKey = key;
    this.connecting = null;
    if (this.openKey !== key) {
      this.openKey = key;
      this.messageId = this.reactingTo = null;
      this.editing = null;
      this.newFrom = null;
      this.#noteNew();
    }
    if (at && !this.loaded[key]?.messages.some((m) => m.id === at)) {
      const reaching = await chatApi.cached(accountId, chatId, { around: at }).catch(() => null);
      if (!this.feeds[accountId]) return;
      if (reaching?.messages.length) this.#setLoaded(key, reaching);
      if (this.openKey !== key) return;
    }
    if (at) this.messageId = at;
    if (!this.loaded[key]) {
      const cached = await chatApi.cached(accountId, chatId).catch(() => null);
      if (!this.feeds[accountId]) return;
      // Nothing on disk isn't "no messages": the first look at the service says.
      if (cached?.messages.length && !this.loaded[key]) this.#setLoaded(key, cached);
      if (this.openKey !== key) return;
    }
    if (skim) this.#dwellTimer = setTimeout(() => this.#arrive(key), DWELL_MS);
    else await this.#arrive(key);
  }

  async #arrive(key: ChatKey) {
    const { accountId } = fromKey(key);
    this.#passing = null;
    this.#readOpen();
    try {
      await this.#sync(key);
      if (this.openKey !== key) return;
      this.#feed(accountId, { error: null });
      this.#readOpen();
    } catch (e) {
      if (this.openKey === key) this.#feed(accountId, { error: String(e) });
    }
  }

  closeChat() {
    clearTimeout(this.#dwellTimer);
    this.#passing = null;
    this.openKey = this.messageId = this.reactingTo = null;
    this.editing = null;
    this.newFrom = null;
  }

  async loadOlder() {
    const key = this.openKey;
    const first = this.thread?.messages[0];
    if (!key || !first || !this.thread?.more || this.loadingOlder) return;
    const { accountId, chatId } = fromKey(key);
    this.loadingOlder = true;
    try {
      const page = await chatApi.older(accountId, chatId, { id: first.id, at: first.createdAt });
      const have = this.loaded[key];
      // Started over from the top meanwhile: this page no longer joins up.
      if (have?.messages[0]?.id === first.id) this.#setLoaded(key, { messages: [...page.messages, ...have.messages], more: page.more });
    } catch (e) {
      this.#fail(String(e));
    } finally {
      this.loadingOlder = false;
    }
  }

  /** Marks the open chat read, if you're looking at it and its messages are on screen. */
  #readOpen(watching = false) {
    const c = this.open;
    if (!c?.unread || c.key === this.#passing || !this.loaded[c.key] || !document.hasFocus()) return;
    if (!watching) this.#noteNew();
    this.#mark(c, false);
  }

  /** Remembers where the open chat was read to, before it's marked read. */
  #noteNew() {
    if (this.open?.unread) this.newFrom = this.open.readAt;
  }

  #mark(c: Chat, unread: boolean) {
    const last = Date.parse(c.lastAt);
    this.#patchChat(c.key, { unread, readAt: unread ? last - 1 : last });
    chatApi.mark(c.accountId, c.id, unread).catch((e) => {
      this.#patchChat(c.key, { unread: !unread, readAt: c.readAt });
      this.#fail(`Couldn't mark the chat ${unread ? "unread" : "read"}: ${e}`);
    });
  }

  toggleUnread() {
    const c = this.current;
    if (!c) return;
    const unread = !c.unread;
    // Still open, it would be read again the next time you come back to the window.
    if (unread && this.openKey === c.key) this.closeChat();
    this.#mark(c, unread);
  }

  /** m: no notifications from this chat, or again. */
  toggleMute(c = this.current) {
    if (!c) return;
    const put = (muted: boolean) => {
      this.#patchChat(c.key, { muted });
      chatApi.mute(c.accountId, c.id, muted).catch((e) => {
        this.#patchChat(c.key, { muted: !muted });
        this.#fail(String(e));
      });
    };
    put(!c.muted);
    this.#undo(c.muted ? "Notifications on" : "Muted. You'll only hear when someone names you", () => put(c.muted));
  }

  #patchChat(key: ChatKey, change: Partial<Chat>) {
    this.chats = this.chats.map((c) => (c.key === key ? { ...c, ...change } : c));
  }

  #patchMessage(key: ChatKey, messageId: string, change: (m: ChatMessage) => ChatMessage) {
    const have = this.loaded[key];
    if (have) this.#setLoaded(key, { ...have, messages: have.messages.map((m) => (m.id === messageId ? change(m) : m)) });
  }

  // ---------- inbox and done ----------

  setView(view: View) {
    if (this.view === view) return;
    this.view = view;
    this.closeChat();
    this.cursorKey = this.visible[0]?.key ?? null;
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
    const at = list.findIndex((x) => x.key === c.key);
    const wasOpen = this.openKey === c.key;
    this.#put(c, done, wakeAt);
    // Dealt with is read, at the service too. A snoozed one comes back as it was.
    const read = done && wakeAt === null && c.unread;
    if (read) this.#mark(c, false);
    if (!this.visible.some((x) => x.key === c.key)) {
      const next = list[at + 1] ?? list[at - 1] ?? null;
      if (this.cursorKey === c.key) this.cursorKey = next?.key ?? null;
      // Like mail: with a chat open, the next one takes its place.
      if (wasOpen && next) this.openChat(next.key, { skim: true });
      else if (wasOpen) this.closeChat();
    }
    this.#undo(said, () => {
      this.#put(c, c.done, c.wakeAt);
      if (read) this.#mark(c, true);
      if (!this.visible.some((x) => x.key === c.key)) return;
      if (wasOpen) this.openChat(c.key);
      else this.cursorKey = c.key;
    });
  }

  #put({ key, accountId, id }: Chat, done: boolean, wakeAt: number | null) {
    const was = this.chats.find((c) => c.key === key);
    const show = (change: Partial<Chat>) => this.#sort(this.chats.map((c) => (c.key === key ? { ...c, ...change } : c)));
    show({ done, wakeAt });
    const told = done && wakeAt !== null ? chatApi.snooze(accountId, id, wakeAt) : chatApi.done(accountId, id, done);
    told.catch((e) => {
      if (was) show({ done: was.done, wakeAt: was.wakeAt });
      this.#fail(String(e));
    });
  }

  // ---------- writing ----------

  draft(key: ChatKey): Draft {
    return this.drafts[key] ?? emptyDraft();
  }

  setDraft(key: ChatKey, change: Partial<Draft>) {
    this.drafts[key] = { ...this.draft(key), ...change };
    clearTimeout(this.#draftTimers.get(key));
    this.#draftTimers.set(key, setTimeout(() => this.#saveDraft(key), SAVE_DRAFT_MS));
  }

  #saveDraft(key: ChatKey) {
    clearTimeout(this.#draftTimers.get(key));
    if (!this.#draftTimers.delete(key)) return;
    const { accountId, chatId } = fromKey(key);
    const d = this.draft(key);
    chatApi.draft(accountId, chatId, isEmptyDraft(d) ? null : $state.snapshot(d)).catch((e) => this.#fail(`Couldn't save what you're writing: ${e}`));
  }

  /** Before the window goes away. */
  flushDrafts() {
    for (const key of [...this.#draftTimers.keys()]) this.#saveDraft(key);
  }

  /** Sends to the open chat: shown at once, and queued on disk so it goes even if the window closes. */
  send(out: Outgoing) {
    const key = this.openKey;
    if (!key) return;
    const { accountId, chatId } = fromKey(key);
    // Queueing it clears the saved draft; a save still waiting would bring that back.
    clearTimeout(this.#draftTimers.get(key));
    this.#draftTimers.delete(key);
    this.drafts[key] = emptyDraft();
    this.messageId = this.newFrom = null;
    const p: Pending = { id: crypto.randomUUID(), chat: key, at: Date.now(), state: "queued", error: null, out };
    this.outbox = [...this.outbox, p];
    this.#queueing = this.#queueing.then(() => chatApi.send(accountId, chatId, p.id, out)).catch((e) => this.sent({ accountId, chatId, id: p.id, error: String(e) }));
  }

  /** The service took a message, or didn't. */
  sent(s: Sent) {
    if (!this.feeds[s.accountId]) return;
    const p = this.outbox.find((x) => x.id === s.id);
    const key = p?.chat ?? keyOf(s.accountId, s.chatId);
    if (!s.message) {
      this.#patchPending(s.id, { state: "failed", error: s.error ?? null });
      this.#fail(`Not sent: ${s.error}`);
      return;
    }
    const m = s.message;
    this.outbox = this.outbox.filter((x) => x.id !== s.id);
    const have = this.loaded[key];
    // A reload may have brought it already. A chat not looked at yet loads whole when it is.
    if (have) this.#setLoaded(key, { ...have, messages: [...have.messages.filter((x) => x.id !== m.id), m] });
    this.#patchChat(key, { preview: p?.out.text.replace(/\s+/g, " ").trim() || "Picture", previewMine: true, previewEvent: false, previewFrom: null, lastAt: m.createdAt, unread: false });
    this.chats = latestFirst(this.chats);
  }

  #patchPending(id: string, change: Partial<Pending>) {
    this.outbox = this.outbox.map((p) => (p.id === id ? { ...p, ...change } : p));
  }

  retry(id: string) {
    const p = this.outbox.find((x) => x.id === id);
    if (p?.state !== "failed") return;
    const { accountId, chatId } = fromKey(p.chat);
    this.#patchPending(id, { state: "queued", error: null });
    chatApi
      .retry(accountId, id)
      .then((found) => (found ? undefined : chatApi.send(accountId, chatId, id, p.out)))
      .catch((e) => this.sent({ accountId, chatId, id, error: String(e) }));
  }

  discard(id: string) {
    const p = this.outbox.find((x) => x.id === id);
    if (!p) return;
    this.outbox = this.outbox.filter((x) => x !== p);
    chatApi.discard(fromKey(p.chat).accountId, id).catch((e) => this.#fail(String(e)));
  }

  async saveEdit(text: string) {
    const m = this.editing;
    const key = this.openKey;
    if (!m || !key) return;
    const { accountId, chatId } = fromKey(key);
    this.editing = null;
    if (text.trim() === m.editText?.trim()) return;
    try {
      const now = await chatApi.edit(accountId, chatId, m.id, text);
      this.#patchMessage(key, m.id, (x) => ({ ...x, ...now, edited: true }));
    } catch (e) {
      // Back in the box, so what was typed isn't lost.
      if (this.openKey === key && !this.editing) this.editing = { ...m, editText: text };
      this.#fail(`Couldn't save the edit: ${e}`);
    }
  }

  /** #: deletes one of my messages for everyone, asking first when that's for good. */
  remove(m: ChatMessage) {
    if (!m.mine) return;
    if (this.service.undoDelete) return void this.#remove(m);
    this.deleting = m;
    this.overlay = "delete";
  }

  confirmDelete() {
    const m = this.deleting;
    this.overlay = this.deleting = null;
    if (m) this.#remove(m);
  }

  async #remove(m: ChatMessage) {
    const key = this.openKey;
    if (!key) return;
    const { accountId, chatId } = fromKey(key);
    const undoable = this.service.undoDelete;
    this.#patchMessage(key, m.id, (x) => ({ ...x, deleted: true }));
    try {
      await chatApi.delete(accountId, chatId, m.id, false);
      if (!undoable) return;
      this.#undo("Message deleted", async () => {
        try {
          await chatApi.delete(accountId, chatId, m.id, true);
          this.#patchMessage(key, m.id, () => m);
        } catch (e) {
          this.#fail(`Couldn't bring it back: ${e}`);
        }
      });
    } catch (e) {
      this.#patchMessage(key, m.id, () => m);
      this.#fail(`Couldn't delete it: ${e}`);
    }
  }

  async react(m: ChatMessage, emoji: string) {
    const key = this.openKey;
    if (!key) return;
    const { accountId, chatId } = fromKey(key);
    this.reactingTo = null;
    const { list, on } = toggleReaction(m.reactions, emoji, this.service.oneReaction);
    this.#patchMessage(key, m.id, (x) => ({ ...x, reactions: list }));
    try {
      await chatApi.react(accountId, chatId, m.id, emoji, on);
    } catch (e) {
      this.#patchMessage(key, m.id, (x) => ({ ...x, reactions: m.reactions }));
      this.#fail(`Couldn't react: ${e}`);
    }
  }

  /** Opens the file in a message. */
  async openFile(m: ChatMessage) {
    if (!this.openKey || this.fetching) return;
    const { accountId, chatId } = fromKey(this.openKey);
    this.fetching = m.id;
    try {
      await chatApi.file(accountId, chatId, m.id);
    } catch (e) {
      this.#fail(String(e));
    } finally {
      this.fetching = null;
    }
  }

  quote(m: ChatMessage) {
    if (!this.openKey) return;
    this.editing = null;
    const quote: Quote = { messageId: m.id, from: m.mine ? "You" : m.fromName, preview: plainText(m.html) };
    this.setDraft(this.openKey, { quote });
  }

  startEdit(m: ChatMessage) {
    if (!m.mine) return;
    if (m.editText === null) this.#fail(this.service.noEdit);
    else this.editing = m;
  }

  /** Starts a chat, or opens the one there is with that person. */
  async create(accountId: AccountId, people: Person[], topic: string | null) {
    const made = await chatApi.create(accountId, people, topic);
    if (!this.feeds[accountId]) return;
    const [c] = ofAccount(accountId, [made]);
    if (!this.chats.some((x) => x.key === c.key)) this.chats = latestFirst([c, ...this.chats]);
    // It's open now, and its messages follow. Waiting for them here would put the cursor in the
    // message box late, out of whatever is being typed in by then.
    void this.goTo(c.key);
  }

  /** Opens a chat wherever it is, with the list showing the half it's in. */
  async goTo(key: ChatKey, at: string | null = null) {
    this.overlay = null;
    this.view = this.chats.find((c) => c.key === key)?.done ? "done" : "inbox";
    await this.openChat(key, { at });
  }

  /** Messages on this PC with these words, in the accounts on screen, newest first. */
  async search(words: string): Promise<(Hit & { chat: ChatKey })[]> {
    // One letter starts half the words there are.
    if (words.length < 2) return [];
    const each = await Promise.all(this.shown.map(async ({ id }) => (await chatApi.search(id, words)).map((h) => ({ ...h, chat: keyOf(id, h.chatId) }))));
    return each.flat().sort((a, b) => Date.parse(b.at) - Date.parse(a.at)).slice(0, HITS);
  }

  // ---------- moving ----------

  /** With a chat open the next one opens, as in mail's reader; otherwise only the highlight moves. */
  moveCursor(by: number) {
    const list = this.visible;
    if (!list.length) return;
    const i = list.findIndex((c) => c.key === this.cursorKey);
    const next = list[Math.max(0, Math.min(list.length - 1, i < 0 ? 0 : i + by))].key;
    if (this.openKey && next !== this.openKey) this.openChat(next, { skim: true });
    else this.cursorKey = next;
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

export const chat = new ChatStore();
