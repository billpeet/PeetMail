// The chat window's state. What it shows comes from chat.db through Rust (local queries), so
// nothing waits on the network; the service brings that up to date behind it.
//
// Every connected account's chats are here, in one list. Hiding an account only leaves them out
// of view, and stops the window asking its service for anything.
//
// Never reload on a timer (src-tauri/src/chat/teams/mod.rs says why). `refresh` runs because the
// user did something: opened the window, came back to it, opened a chat, pressed Ctrl+R. Rust
// also says when something has arrived (`arrived`): Teams with a sync server, WhatsApp and Signal always.
import { chatVisibility } from "./accounts.svelte";
import {
  bridgeApi,
  chatApi,
  dotOf,
  emptyDraft,
  fromKey,
  isEmptyDraft,
  keyOf,
  labelOf,
  latestFirst,
  ofAccount,
  providerOf,
  pendingBubble,
  toggleReaction,
  serviceOf,
  type AccountChat,
  type AccountId,
  type Chat,
  type ChatAccount,
  type ChatKey,
  type Older,
  type ChatListing,
  type ChatMessage,
  type Draft,
  type Handed,
  type Hit,
  type LinkEvent,
  type LiveChange,
  type LiveStatus,
  type Loaded,
  type Provider,
  type Outgoing,
  type Pending,
  type Person,
  type Queued,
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
  /** Whose it is, in case the number comes to stand for another. */
  name: string;
  /** There's something to show: chats from disk, or the first answer from the service. */
  listed: boolean;
  loading: boolean;
  error: string | null;
  /** Where its older chats are, if there are any. */
  more: string | null;
  live: LiveStatus;
};
const newFeed = (name: string): Feed => ({ name, listed: false, loading: false, error: null, more: null, live: { state: "off", detail: null } });
/** What the refresh button shows for several accounts: what needs seeing to first. */
const WORST: LiveStatus["state"][] = ["problem", "connecting", "live", "leaving", "off"];

const inOrder = (all: ChatMessage[]) => all.sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt));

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
  /** An account that could go on through the chat bridge: the user is asked, and then it does. */
  moving = $state<AccountId | null>(null);
  movingNow = $state(false);
  /** Messages this PC has that could go to the user's others (docs/user/chat-bridge.md). */
  older = $state.raw<Older[]>([]);
  /** The account whose older messages the user is asked about. */
  adding = $state<AccountId | null>(null);
  toast = $state<{ text: string; undo?: boolean; error?: boolean } | null>(null);
  overlay = $state<"new" | "help" | "jump" | "snooze" | "link" | "unlink" | "bridge" | "older" | "delete" | null>(null);
  /** Services a phone can be linked for, and the one the dialog is about. */
  linkable = $state<Provider[]>([]);
  linkFor = $state<Provider>("whatsapp");
  /** Linking a phone: the code to scan, or what went wrong. Null until either. */
  link = $state.raw<{ state: "code"; size: number; path: string } | { state: "failed"; error: string } | null>(null);
  /** What a dialog is about, from when it opened: what's highlighted or open can change under it.
   * The message whose deletion can't be undone, and the chat to snooze. */
  deleting = $state.raw<{ chat: ChatKey; m: ChatMessage } | null>(null);
  snoozing = $state<ChatKey | null>(null);
  view = $state<View>("inbox");
  /** The highlighted chat (j/k), and the open one. */
  cursorKey = $state<ChatKey | null>(null);
  openKey = $state<ChatKey | null>(null);
  /** Goes up when there's an agent's message in the box to finish. */
  handed = $state(0);
  /** Goes up when another chat opens, and not when the open one gets another id. */
  opened = $state(0);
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

  /** What was on disk as the window opened is here. */
  #ready = false;
  /** The link being made: null before its number is known. */
  #linking: number | null = null;
  /** Which attempt at linking this is, and what was heard before its number was known. */
  #attempt = 0;
  #linkHeard: LinkEvent[] | null = null;
  /** Goes up each time the accounts are asked for: only the last answer counts. */
  #asked = 0;
  /** How often each account's chats changed by themselves: a list read before that is older. */
  #changes = new Map<AccountId, number>();
  /** What arrived while it's found out where chats have gone. */
  #held = new Map<AccountId, LiveChange>();
  /** Chats the service wouldn't mark read, as they were then: not again until something's new. */
  #refused = new Map<ChatKey, string>();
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
  /** The last messages of mine that got there, and how many there have been. */
  #went: { n: number; key: ChatKey; m: ChatMessage }[] = [];
  #sends = 0;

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
    this.lookLinkable();
    const wanted = await chatApi.wanted().catch(() => null);
    if (wanted) this.#unhide(wanted);
    await this.#reload();
    this.#ready = true;
    await this.takeHanded();
  }

  /** The accounts as they are now: what's gone is forgotten, and what's new shows. */
  async #reload() {
    const turn = ++this.#asked;
    let accounts;
    try {
      accounts = await chatApi.accounts();
    } catch (e) {
      this.accounts ??= [];
      return this.#fail(String(e));
    }
    if (turn !== this.#asked) return;
    this.accounts = accounts;
    const ids = this.connected.map((a) => a.id);
    const same = (id: AccountId) => this.connected.some((a) => a.id === id && a.name === this.feeds[id].name);
    for (const id of Object.keys(this.feeds) as AccountId[]) if (!same(id)) this.#forget(id);
    if (chatVisibility.among(ids).length < chatVisibility.hidden.length) chatVisibility.set(chatVisibility.among(ids));
    if (ids.length && !this.shown.length) chatVisibility.set([]);
    const fresh = this.connected.filter((a) => !this.feeds[a.id]);
    await Promise.all(fresh.map((a) => this.#begin(a)));
    this.#settle();
    await this.refresh(fresh.map((a) => a.id).filter((id) => this.#shownIds.has(id)));
  }

  /** An account was added or signed out in the main window. */
  accountsChanged() {
    return this.#reload();
  }

  /** What's on disk. */
  async #begin({ id, name }: ChatAccount) {
    this.feeds = { ...this.feeds, [id]: newFeed(name) };
    const heard = this.#liveHeard.get(id);
    // A change announced while the answer was on its way is the newer of the two.
    chatApi.live(id).then((s) => { if (heard === this.#liveHeard.get(id)) this.liveStatus({ accountId: id, ...s }); }, () => {});
    try {
      const { chats, drafts, outbox } = await this.#disk(id);
      if (!this.feeds[id]) return;
      this.#setChats(id, chats);
      // What was typed in the meantime is the newer.
      this.drafts = { ...Object.fromEntries(Object.entries(drafts).map(([chatId, d]) => [keyOf(id, chatId), d])), ...this.drafts };
      const queued = new Set(this.outbox.map((p) => p.id));
      this.outbox = [...outbox.filter((p) => !queued.has(p.id)).map(({ chatId, ...p }) => ({ ...p, chat: keyOf(id, chatId) })), ...this.outbox];
      this.#feed(id, { listed: chats.length > 0 });
    } catch (e) {
      this.#feed(id, { error: String(e) });
    }
  }

  /** An account's chats from disk, read again if something changed meanwhile. */
  async #disk(id: AccountId) {
    for (;;) {
      const changes = this.#changes.get(id);
      const found = await chatApi.start(id);
      if (changes === this.#changes.get(id)) return found;
    }
  }

  #changed(id: AccountId) {
    this.#changes.set(id, (this.#changes.get(id) ?? 0) + 1);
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
    this.#held.delete(id);
    this.undoable = null;
    this.#dropDialogs(other);
  }

  /** Closes a dialog about a chat that's gone. */
  #dropDialogs(there: (key: ChatKey) => boolean) {
    if (this.snoozing && !there(this.snoozing)) {
      this.snoozing = null;
      if (this.overlay === "snooze") this.overlay = null;
    }
    if (this.deleting && !there(this.deleting.chat)) {
      this.deleting = null;
      if (this.overlay === "delete") this.overlay = null;
    }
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
      await this.#reload();
      const now = this.accounts?.find((a) => a.id === id);
      if (now?.unlinked) this.askLink(now.provider);
      else if (now) await chatApi.connect(id);
    } catch (e) {
      this.#fail(String(e));
    }
  }

  // ---------- linking a phone ----------

  /** Services whose phone isn't linked, or never was. */
  get unlinked(): Provider[] {
    return this.linkable.filter((p) => !this.accounts?.some((a) => a.provider === p));
  }

  /** Which services can be linked: a chat bridge can turn up after the window. */
  lookLinkable() {
    chatApi.linkable().then((all) => (this.linkable = all), () => {});
  }

  askLink(provider: Provider) {
    this.linkFor = provider;
    this.overlay = "link";
  }

  async startLink() {
    const attempt = ++this.#attempt;
    this.link = null;
    this.#linking = null;
    this.#linkHeard = [];
    let id: number | null = null;
    try {
      id = await chatApi.link(this.linkFor);
    } catch (e) {
      if (attempt === this.#attempt) this.link = { state: "failed", error: String(e) };
    }
    // Closed, or begun again, before the answer came.
    if (attempt !== this.#attempt || this.overlay !== "link") return id === null ? undefined : void chatApi.cancelLink(id).catch(() => {});
    this.#linking = id;
    const heard = this.#linkHeard ?? [];
    this.#linkHeard = null;
    for (const e of heard) await this.linked(e);
  }

  /** The dialog closed. */
  cancelLink() {
    if (this.#linking !== null) chatApi.cancelLink(this.#linking).catch(() => {});
    this.#attempt++;
    this.#linking = this.link = this.#linkHeard = null;
  }

  async linked(e: LinkEvent) {
    // An event can beat the number here, and may be about an earlier attempt.
    if (this.#linkHeard && e.state !== "done") return void this.#linkHeard.push(e);
    const ours = this.overlay === "link" && e.id === this.#linking;
    if (e.state !== "done") {
      if (ours) this.link = e;
      return;
    }
    if (ours) this.overlay = this.#linking = this.link = null;
    // One given up as the phone said yes is linked all the same.
    else if (this.#linkHeard) this.#linkHeard.push({ id: e.id, state: "done", accountId: e.accountId });
    this.#unhide(e.accountId);
    // The same phone linked again is a new account in place of the old one.
    await this.#reload();
  }

  askUnlink(id: AccountId) {
    this.unlinking = id;
    this.overlay = "unlink";
  }

  /** The phone was linked to the bridge, and this PC goes on as it was all the same. */
  staysOff(why: string) {
    this.#fail(why);
  }

  askOlder(id: AccountId) {
    this.adding = id;
    this.overlay = "older";
  }

  /** Adds this PC's older messages for the others, or doesn't and won't ask again. */
  async answerOlder(what: "add" | "decline") {
    const id = this.adding;
    this.overlay = this.adding = null;
    if (id === null) return;
    try {
      await bridgeApi.olderDo(id, what);
      this.show({ text: what === "add" ? "Adding them for your other PCs. Settings → Chat bridge shows how far it is" : "You can still add them under Settings → Chat bridge" });
    } catch (e) {
      this.#fail(String(e));
    }
  }

  askBridge(id: AccountId) {
    this.moving = id;
    this.overlay = "bridge";
  }

  /** This PC lets go of the phone, and gets its chats through the chat bridge. */
  async useBridge() {
    const id = this.moving;
    if (id === null || this.movingNow) return;
    this.movingNow = true;
    try {
      const done = await bridgeApi.use(id);
      // Scanned for the bridge, this PC goes over by itself. Unless it was called off meanwhile.
      if (!done) return void (this.overlay === "bridge" && this.askLink(providerOf(id)));
      if (this.overlay === "bridge") this.overlay = null;
      await this.#reload();
      this.show({ text: "This PC gets these chats through your chat bridge now" });
    } catch (e) {
      if (this.overlay === "bridge") this.overlay = null;
      this.#fail(String(e));
    } finally {
      this.movingNow = false;
    }
  }

  async unlink(forget: boolean) {
    const id = this.unlinking;
    this.overlay = this.unlinking = null;
    if (id === null) return;
    try {
      const left = await chatApi.unlink(id, forget);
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
    // Before the first look, that's what is going on.
    if (this.accounts) void this.#reload();
    if (!this.connected.length) return;
    this.#wake();
    const stale = this.#stale();
    this.refresh(stale);
    // An account being asked marks it read once its answer is here.
    if (this.open && !stale.includes(this.open.accountId)) this.#readOpen(this.open.accountId);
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
    const changes = this.#changes.get(id);
    try {
      const open = this.openKey && fromKey(this.openKey).accountId === id ? this.openKey : null;
      const [{ chats, next }] = await Promise.all([chatApi.refresh(id), open ? this.#sync(open) : null]);
      // Something arrived meanwhile: this list may be from before that.
      const now = changes === this.#changes.get(id) ? chats : (await this.#disk(id)).chats;
      if (!this.feeds[id]) return;
      this.#take(id, { chats: now, next });
      this.#feed(id, { error: null });
      if (!this.openKey) this.#settle();
      this.#readOpen(id);
    } catch (e) {
      this.#feed(id, { error: String(e) });
    } finally {
      this.#feed(id, { listed: true, loading: false });
    }
  }

  #take(id: AccountId, list: ChatListing) {
    this.#replace({ accountId: id, chats: list.chats, changed: [] });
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
  arrived(e: LiveChange) {
    if (!this.feeds[e.accountId]) return;
    this.#changed(e.accountId);
    this.#replace(e);
  }

  /** An account's chats are these now, or with a service that doesn't say all, these among others. */
  #replace({ accountId, chats, changed }: LiveChange) {
    const held = this.#held.get(accountId);
    if (held) return void this.#held.set(accountId, { accountId, chats, changed: [...held.changed, ...changed] });
    const now = new Set(chats.map((c) => keyOf(accountId, c.id)));
    if (!serviceOf(accountId).whole) {
      return this.#show({ accountId, chats: [...chats, ...this.chats.filter((c) => c.accountId === accountId && !now.has(c.key))], changed });
    }
    // One that matters here and isn't among them has gone, or goes by another id. Until that's
    // known nothing changes: what's being typed stays where it is.
    const mine = [this.openKey, this.cursorKey, this.snoozing, this.deleting?.chat, ...Object.keys(this.drafts), ...this.outbox.map((p) => p.chat)] as (ChatKey | null | undefined)[];
    const missing = [...new Set(mine)].filter((key): key is ChatKey => !!key && fromKey(key).accountId === accountId && !now.has(key));
    if (!missing.length) return this.#show({ accountId, chats, changed });
    const first: LiveChange = { accountId, chats, changed };
    this.#held.set(accountId, first);
    void this.#moves(accountId, missing).then((moves) => {
      const latest = this.#held.get(accountId);
      if (!latest) return;
      this.#held.delete(accountId);
      const listed = new Set(latest.chats.map((c) => keyOf(accountId, c.id)));
      const renamed: string[] = [];
      for (const [was, is] of moves) {
        if (was !== is && listed.has(is)) (this.#rename(was, is), renamed.push(fromKey(is).chatId));
        else if (!listed.has(was)) this.#dropDraft(was);
      }
      const now = { ...latest, changed: [...latest.changed, ...renamed] };
      // Another list came meanwhile, and may miss others.
      if (latest !== first) this.#replace(now);
      else this.#show(now);
    });
  }

  /** What these chats go by now. One that couldn't be asked about isn't among them. */
  async #moves(accountId: AccountId, keys: ChatKey[]): Promise<[ChatKey, ChatKey][]> {
    const asked = await Promise.all(keys.map((was) => chatApi.now(accountId, fromKey(was).chatId).then((id): [ChatKey, ChatKey] => [was, keyOf(accountId, id)], () => null)));
    return asked.filter((m) => m !== null);
  }

  #dropDraft(key: ChatKey) {
    const { [key]: _, ...drafts } = this.drafts;
    this.drafts = drafts;
    clearTimeout(this.#draftTimers.get(key));
    this.#draftTimers.delete(key);
  }

  #show({ accountId, chats, changed }: LiveChange) {
    this.#setChats(accountId, chats);
    this.#feed(accountId, { listed: true });
    const there = (key: ChatKey) => fromKey(key).accountId !== accountId || this.chats.some((c) => c.key === key);
    if (this.openKey && !there(this.openKey)) this.closeChat();
    if (this.cursorKey && !there(this.cursorKey)) this.cursorKey = this.openKey ?? this.visible[0]?.key ?? null;
    this.#dropDialogs(there);
    if (!changed.length) return;
    this.#arriving = this.#arriving.then(async () => {
      for (const id of changed) {
        const key = keyOf(accountId, id);
        const have = this.loaded[key];
        if (!have) continue;
        const began = this.#sends;
        const fresh = await chatApi.cached(accountId, id, { from: have.messages[0]?.createdAt }).catch(() => null);
        if (fresh && this.feeds[accountId]) this.#setLoaded(key, this.#withSent(key, fresh, began));
      }
      // Watching it arrive: no line to say it's new.
      this.#readOpen(accountId, true);
    });
  }

  /** A chat goes by another id now: everything kept about it here goes along. */
  #rename(was: ChatKey, is: ChatKey) {
    const draft = this.drafts[was];
    const { [was]: loaded, ...others } = this.loaded;
    this.outbox = this.outbox.map((p) => (p.chat === was ? { ...p, chat: is } : p));
    this.#dropDraft(was);
    // With one on either side, the one on screen is the one being written.
    if (draft && !isEmptyDraft(draft) && (this.openKey === was || isEmptyDraft(this.draft(is)))) this.setDraft(is, draft);
    this.loaded = loaded && !others[is] ? { ...others, [is]: loaded } : others;
    if (this.openKey === was) this.openKey = is;
    if (this.cursorKey === was) this.cursorKey = is;
    if (this.#passing === was) this.#passing = is;
    if (this.snoozing === was) this.snoozing = is;
    if (this.deleting?.chat === was) this.deleting = { ...this.deleting, chat: is };
    this.undoable = null;
  }

  #setLoaded(key: ChatKey, l: Loaded) {
    this.loaded = { ...this.loaded, [key]: l };
  }

  /** What was asked for before a message of mine got there doesn't have it yet. */
  #withSent(key: ChatKey, l: Loaded, began: number): Loaded {
    const late = this.#went.filter((w) => w.n > began && w.key === key && !l.messages.some((m) => m.id === w.m.id)).map((w) => w.m);
    return late.length ? { ...l, messages: inOrder([...l.messages, ...late]) } : l;
  }

  async #sync(key: ChatKey) {
    const { accountId, chatId } = fromKey(key);
    const began = this.#sends;
    const fresh = await chatApi.sync(accountId, chatId, this.loaded[key]?.messages[0]?.createdAt ?? null);
    if (this.feeds[accountId]) this.#setLoaded(key, this.#withSent(key, fresh, began));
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
    this.#refused.delete(key);
    if (this.openKey !== key) {
      this.openKey = key;
      this.opened++;
      this.messageId = this.reactingTo = null;
      this.editing = null;
      this.newFrom = null;
      this.#noteNew();
    }
    if (at && !this.loaded[key]?.messages.some((m) => m.id === at)) {
      const began = this.#sends;
      const reaching = await chatApi.cached(accountId, chatId, { around: at }).catch(() => null);
      if (!this.feeds[accountId]) return;
      if (reaching?.messages.length) this.#setLoaded(key, this.#withSent(key, reaching, began));
      if (this.openKey !== key) return;
    }
    if (at) this.messageId = at;
    if (!this.loaded[key]) {
      const began = this.#sends;
      const cached = await chatApi.cached(accountId, chatId).catch(() => null);
      if (!this.feeds[accountId]) return;
      // Nothing on disk isn't "no messages": the first look at the service says.
      if (cached?.messages.length && !this.loaded[key]) this.#setLoaded(key, this.#withSent(key, cached, began));
      if (this.openKey !== key) return;
    }
    // By whatever id it has by then.
    if (skim) this.#dwellTimer = setTimeout(() => this.#passing && this.#arrive(this.#passing), DWELL_MS);
    else await this.#arrive(key);
  }

  async #arrive(key: ChatKey) {
    const { accountId } = fromKey(key);
    this.#passing = null;
    this.#readOpen(accountId);
    try {
      await this.#sync(key);
      if (this.openKey !== key) return;
      this.#feed(accountId, { error: null });
      this.#readOpen(accountId);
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

  /** Marks the open chat read, if you're looking at it, its messages are on screen, and it's the
   * one `accountId` has news of. `watching`: that came by itself. */
  #readOpen(accountId: AccountId, watching = false) {
    const c = this.open;
    if (c?.accountId !== accountId) return;
    // One the service refused would be tried again with everything that arrives.
    if (watching && this.#refused.get(c.key) === c.lastAt) return;
    if (!c.unread || c.key === this.#passing || !this.loaded[c.key] || !document.hasFocus()) return;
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
      if (!unread) this.#refused.set(c.key, c.lastAt);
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
  askSnooze(c = this.current) {
    if (!c) return;
    this.snoozing = c.key;
    this.overlay = "snooze";
  }

  snooze(until: Date) {
    const c = this.chats.find((x) => x.key === this.snoozing);
    this.overlay = this.snoozing = null;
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
      // With another open, the keys stay with that one.
      else if (!this.openKey) this.cursorKey = c.key;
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

  /** One is on its way that wasn't typed here. */
  queued({ accountId, pending: { chatId, ...p } }: Queued) {
    if (!this.feeds[accountId] || this.outbox.some((x) => x.id === p.id)) return;
    // A start that's being read may not have it yet.
    this.outbox = [...this.outbox, { ...p, chat: keyOf(accountId, chatId) }];
  }

  /** Puts an agent's message in its chat's box, for you to finish. What's in there already stays. */
  async takeHanded() {
    // Not before the chats are here: `init` does it then.
    if (!this.#ready) return;
    for (const h of await chatApi.handed().catch((): Handed[] => [])) {
      const key = keyOf(h.accountId, h.chatId);
      if (!this.chats.some((c) => c.key === key)) {
        this.#fail("That chat isn't here any more");
        continue;
      }
      this.#unhide(h.accountId);
      const { text, quote } = this.draft(key);
      this.setDraft(key, { text: text.trim() ? `${text.trimEnd()}\n\n${h.text}` : h.text, quote: h.quote ?? quote });
      await this.goTo(key);
      this.handed++;
    }
  }

  /** The service took a message, or didn't. */
  sent(s: Sent) {
    if (!this.feeds[s.accountId]) return;
    this.#changed(s.accountId);
    const p = this.outbox.find((x) => x.id === s.id);
    const key = p?.chat ?? keyOf(s.accountId, s.chatId);
    if (!s.message) {
      this.#patchPending(s.id, { state: "failed", error: s.error ?? null });
      this.#fail(`Not sent: ${s.error}`);
      return;
    }
    const m = s.message;
    this.outbox = this.outbox.filter((x) => x.id !== s.id);
    this.#went = [...this.#went.slice(-20), { n: ++this.#sends, key, m }];
    const have = this.loaded[key];
    // A reload may have brought it already. A chat not looked at yet loads whole when it is.
    if (have) this.#setLoaded(key, { ...have, messages: inOrder([...have.messages.filter((x) => x.id !== m.id), m]) });
    // An answer can be here before word that this got there.
    const c = this.chats.find((x) => x.key === key);
    if (c && Date.parse(c.lastAt) > Date.parse(m.createdAt)) return;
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
    const chat = this.openKey;
    if (!chat) return;
    if (this.service.undoDelete) return void this.#remove(chat, m);
    this.deleting = { chat, m };
    this.overlay = "delete";
  }

  confirmDelete() {
    const asked = this.deleting;
    this.overlay = this.deleting = null;
    if (asked) this.#remove(asked.chat, asked.m);
  }

  async #remove(key: ChatKey, m: ChatMessage) {
    const { accountId, chatId } = fromKey(key);
    const undoable = serviceOf(accountId).undoDelete;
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

  /** Opens the nth file in a message. */
  async openFile(m: ChatMessage, n = 0) {
    if (!this.openKey || this.fetching) return;
    const { accountId, chatId } = fromKey(this.openKey);
    this.fetching = m.id;
    try {
      await chatApi.file(accountId, chatId, m.id, n);
    } catch (e) {
      this.#fail(String(e));
    } finally {
      this.fetching = null;
    }
  }

  quote(m: ChatMessage) {
    if (!this.openKey) return;
    this.editing = null;
    const quote: Quote = { messageId: m.id, from: m.mine ? "You" : m.fromName, preview: plainText(concealed(m.html)) };
    this.setDraft(this.openKey, { quote });
  }

  startEdit(m: ChatMessage) {
    if (!m.mine) return;
    if (m.editText === null) this.#fail(this.service.noEdit);
    else this.editing = m;
  }

  /** Starts a chat, or opens the one there is with that person. False when it's there but didn't
   * open: `wanted` says whether whoever asked is still waiting for it. */
  async create(accountId: AccountId, people: Person[], topic: string | null, wanted: () => boolean): Promise<boolean> {
    const made = await chatApi.create(accountId, people, topic);
    if (!this.feeds[accountId]) return false;
    const [c] = ofAccount(accountId, [made]);
    if (!this.chats.some((x) => x.key === c.key)) this.chats = latestFirst([c, ...this.chats]);
    // It's open now, and its messages follow. Waiting for them here would put the cursor in the
    // message box late, out of whatever is being typed in by then.
    if (!wanted() || !this.#shownIds.has(accountId)) return false;
    void this.goTo(c.key);
    return true;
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
    // Not under a dialog: what that's about would change.
    if (this.overlay !== null) return;
    const run = this.undoable;
    this.undoable = null;
    if (this.toast?.undo) this.toast = null;
    run?.();
  }
}

/** What its writer hid isn't given away by whoever answers it. */
export function concealed(html: string): string {
  return html.replace(/<span data-spoiler="">.*?<\/span>/g, "■■■■");
}

/** Text of a message's (sanitized) HTML. Parsed inertly: nothing in it loads or runs. */
export function plainText(html: string): string {
  return new DOMParser().parseFromString(html.replace(/<br>|<\/p>/g, " "), "text/html").body.textContent?.trim() ?? "";
}

export const chat = new ChatStore();
