import {
  api,
  agentsApi,
  settingsSyncApi,
  type Action,
  type ElsewhereAccount,
  type Bootstrap,
  type Signature,
  type DraftDoc,
  type DraftFile,
  type DraftKind,
  type SavedDraft,
  type Folder,
  type MailFolder,
  type MailRules,
  type Mailbox,
  type MessageRow,
  type OutboxStatus,
  type Preferences,
  type RecentOpen,
  type Invite,
  type Rsvp,
  type SplitInfo,
  type SyncStatus,
  type ThreadRow,
  type QueuedSend,
  type SendOutcome,
  type SnoozedThread,
  type UnsubscribeWay,
} from "./api";
import { parseMailto, unsubscribeMail } from "./mailto";
import { textToHtml } from "./richtext";
import type { HelpPage } from "./docs";
import { getBody, prefetchBody } from "./bodies";
import type { Snippet } from "./snippets";
import { hasOwnText, startingSignature, withSignature } from "./signatures";
import { mergeFiles } from "./draftFiles";
import { attached, going } from "./pictures";
import { calendar } from "./calendar.svelte";
import { layout } from "./layout.svelte";
import { visibility } from "./accounts.svelte";
import { stepZoom } from "./zoom";
import * as selection from "./selection";
import { folderLabel } from "./folders";
import { MAILBOX_TITLES } from "./mailboxes";
import { chatApi } from "./chat";
import { isDesktop } from "./platform";
import { formatSendAt, senderName } from "./format";
import { bareSubject, guestsOf } from "./meeting";

const PAGE = 200;
/** Most rows `list_threads` returns for one query. */
const LIST_MAX = 1000;
/** Load the next page when the selection gets this close to the end. */
const LOAD_AHEAD = 50;
const REFRESH_DEBOUNCE_MS = 150;
const PREFETCH_DELAY_MS = 120;
const TOAST_MS = 5000;
/** In the preview layout, a conversation counts as read once it's been shown this long. */
const PREVIEW_DWELL_MS = 1500;

export type View = "list" | "reader" | "calendar";
export type Overlay = null | "help" | "settings" | "palette" | "event" | "quickadd" | "snooze" | "editevent" | "whatsnew" | "changelog" | "docs" | "folders" | "move" | "unsubscribe" | "remind" | "attachment" | "agentrequest";
/** What the mail list shows: a mailbox, messages scheduled to send, or a custom folder or Gmail label (`Mail.folderId`). */
export type MailView = Mailbox | "scheduled" | "drafts" | "folder" | "label";

/** Actions that take a conversation out of the list it's in. */
const REMOVALS: Action[] = ["archive", "archiveSnoozed", "trash", "moveToInbox", "spam", "notSpam"];

/** The pages of Settings, in sidebar order. */
export type SettingsPage = "accounts" | "mail" | "away" | "calendar" | "appearance" | "notifications" | "storage" | "updates" | "privacy" | "sync" | "bridge" | "agents" | "apps";

export type ComposerState = {
  /** The account it's sent from. */
  accountId: number;
  kind: DraftKind;
  /** Message replied to or forwarded. */
  referenceMessageId: number | null;
  /** Its conversation: while that's on screen, the composer sits under it in the reader. */
  conversationId: string | null;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  /** The text as plain text (kept in step with `html` by the composer). */
  body: string;
  /** The text as the editor's HTML. */
  html: string;
  /** Files attached so far. */
  attachments: DraftFile[];
  /** Forwards: names of the original's attachments taken out. */
  droppedAttachments: string[];
  /** Remind me then (UTC ISO) if nobody has replied. */
  remindAt?: string | null;
  /** The saved draft it's kept in, once it has been saved. */
  draftId: number | null;
  /** A draft started in Outlook or Gmail. */
  imported?: boolean;
  /** false: don't take focus when it appears (a draft shown again under its conversation). */
  focus?: boolean;
};

/**
 * Whether a composer holds anything worth keeping as a draft: something you wrote or
 * attached. A reply's own To and subject are filled in for you, so they don't count.
 */
export function worthKeeping(c: ComposerState): boolean {
  const typed = (s: string) => s.trim().length > 0;
  // The signature it opened with isn't something you wrote.
  if ((c.html ? hasOwnText(c.html) : typed(c.body)) || going(c.attachments, c.html).length) return true;
  if (c.kind === "new") return typed(c.to) || typed(c.cc) || typed(c.bcc) || typed(c.subject);
  if (c.kind === "forward") return typed(c.to) || typed(c.cc) || typed(c.bcc) || c.droppedAttachments.length > 0;
  return typed(c.bcc);
}

/** A new-message draft as a row of the Inbox list. */
function draftRow(d: SavedDraft): ThreadRow {
  return {
    messageId: -d.id,
    accountId: d.accountId,
    conversationId: `draft:${d.id}`,
    subject: d.draft.subject,
    fromName: null,
    fromAddress: null,
    receivedAt: d.updatedAt,
    preview: d.draft.body.split("\n").find((l) => l.trim()) ?? "",
    messageCount: 1,
    unreadCount: 0,
    isFlagged: false,
    hasAttachments: attached(d.draft.attachments).length > 0,
    sortAt: d.updatedAt,
    reminder: false,
    noReply: false,
    draftId: d.id,
    draftTo: d.draft.to.replace(/[,;\s]+$/, "") || d.draft.bcc.replace(/[,;\s]+$/, ""),
  };
}

/**
 * The Inbox list with new-message drafts among the conversations, newest first, like
 * Superhuman. Drafts older than the oldest loaded conversation wait until more loads
 * (`complete`: nothing more to load).
 */
export function withDraftRows(rows: ThreadRow[], drafts: SavedDraft[], complete: boolean): ThreadRow[] {
  const plain = rows.filter((r) => r.draftId === undefined);
  const oldest = plain.at(-1)?.sortAt;
  const time = (s: string) => Date.parse(s);
  const extra = drafts
    .filter((d) => d.draft.conversationId === null)
    .map(draftRow)
    .filter((r) => complete || oldest === undefined || time(r.sortAt) >= time(oldest));
  return [...plain, ...extra].sort((a, b) => time(b.sortAt) - time(a.sortAt));
}

/** What each open composer last saved (or opened with), so closing one unchanged doesn't
 * save over a newer version of its draft from Outlook or Gmail. */
const lastSaved = new WeakMap<ComposerState, string>();

/** The ids of the files it had then. */
function hadFiles(c: ComposerState): number[] | null {
  const last = lastSaved.get(c);
  return last ? (JSON.parse(last)[1] as DraftDoc).attachments.map((f) => f.id) : null;
}

const draftDoc = (c: ComposerState): DraftDoc => ({
  kind: c.kind,
  referenceMessageId: c.referenceMessageId,
  conversationId: c.conversationId,
  to: c.to,
  cc: c.cc,
  bcc: c.bcc,
  subject: c.subject,
  body: c.body,
  html: c.html,
  attachments: c.attachments,
  droppedAttachments: c.droppedAttachments,
  remindAt: c.remindAt ?? null,
  imported: c.imported,
});

/** A draft's reminder, unless its time went by while it lay there. */
const stillAhead = (at: string | null | undefined) => (at && new Date(at).getTime() > Date.now() ? at : null);

export type MailingList = { messageId: number; accountId: number; name: string; way: UnsubscribeWay };

/** `undo`: with z. `step`: what an agent did, with a button, as z is for what you do. */
export type Toast = { text: string; undo?: boolean; error?: boolean; step?: number };

/** "Undid: archived 3 conversations". */
function undid({ label, kept }: { label: string; kept: number }): string {
  const but = kept ? `, except ${kept} changed since` : "";
  return `Undid: ${label[0].toLowerCase()}${label.slice(1)}${but}`;
}

/** Where you were before an action, by conversation key (MailStore.#place). */
interface Place {
  movedOn: number;
  pinned: ThreadRow | RecentOpen | null;
  current: string | null;
  /** The conversations above the current one, nearest first. */
  above: string[];
}

/** What a folder or label was picked for. */
type Picked = {
  targets: ThreadRow[];
  place: Place;
  /** Trash or Junk, when that's where they were picked. */
  from: Mailbox | null;
  wasCurrent: boolean;
  wasListed: boolean;
};

class MailStore {
  boot = $state<Bootstrap | null>(null);
  /** Signed-in accounts; their inboxes make up the unified inbox. */
  accounts = $derived(this.boot?.accounts.filter((a) => a.signedIn) ?? []);
  /** Those you sign in to yourself: the ones with a calendar, contacts and chat. The rest are shared mailboxes. */
  ownAccounts = $derived(this.accounts.filter((a) => !a.sharedVia));
  /** The first of them: the default for new mail and events. */
  account = $derived(this.ownAccounts[0] ?? null);

  accountOf(id: number) {
    return this.boot?.accounts.find((a) => a.id === id) ?? null;
  }

  /** The account a shared mailbox is opened with; any other account is its own. */
  ownerOf(id: number) {
    const a = this.accountOf(id);
    return a?.sharedVia ? this.accountOf(a.sharedVia) : a;
  }

  /** The signature settings for an account, if it has any. */
  signatureOf(accountId: number): Signature | null {
    const email = this.accountOf(accountId)?.email.toLowerCase();
    return this.signatures.find((s) => s.address === email) ?? null;
  }

  /** The signature a new composer starts with: "" when there's none for this kind of message. */
  startingSignature(accountId: number, kind: DraftKind): string {
    return startingSignature(this.signatureOf(accountId), kind);
  }

  /** True for any of your own addresses. A shared mailbox's is only in its own mail: elsewhere
   * it's whoever wrote from it. */
  isMe(address: string | null | undefined, accountId: number | undefined = this.current?.accountId): boolean {
    const a = address?.toLowerCase();
    return !!a && (this.boot?.accounts.some((x) => x.email.toLowerCase() === a && (!x.sharedVia || x.id === accountId)) ?? false);
  }

  /** Accounts toggled off in the footer legend (still signed in). */
  get hiddenIds(): number[] {
    return visibility.among(this.accounts.map((a) => a.id));
  }

  /** Announce a shared mailbox's new mail, or don't. */
  async setSharedNotify(id: number, on: boolean) {
    try {
      await api.setSharedMailboxNotify(id, on);
      if (this.boot) this.boot = { ...this.boot, accounts: this.boot.accounts.map((a) => (a.id === id ? { ...a, notify: on } : a)) };
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** Footer legend click: hide or show an account's mail and events. */
  async toggleAccount(id: number) {
    if (!visibility.toggle(id, this.accounts.map((a) => a.id))) {
      this.showToast({ text: "At least one account stays visible" });
      return;
    }
    this.selected = 0;
    this.clearChecked();
    await Promise.all([this.refresh(), calendar.refresh()]);
  }

  /** Dot colour that tells accounts apart (by sign-in order). */
  accountColor(id: number): string {
    const i = Math.max(0, this.boot?.accounts.findIndex((a) => a.id === id) ?? 0);
    return ["bg-tone-7", "bg-tone-3", "bg-tone-5", "bg-tone-1", "bg-tone-8"][i % 5];
  }
  folder = $state<Folder | null>(null);

  splits = $state.raw<SplitInfo[]>([]);
  splitIndex = $state(0);
  /**
   * Indexes of the tabs to show. With "hide empty splits" on, empty splits are left out,
   * but Inbox and the tab you're on always stay, so the view never jumps from under you.
   */
  visibleSplits = $derived(
    this.splits
      .map((_, i) => i)
      .filter((i) => {
        const s = this.splits[i];
        return !this.boot?.preferences.hideEmptySplits || s.builtin || s.count > 0 || i === this.splitIndex;
      }),
  );
  /** Active search text; when non-null the list shows search results across all mail. */
  search = $state<string | null>(null);
  /**
   * The server search for `query` (Ctrl+Enter, or the row under the results): running, or
   * done with what it found. Its results join the list while the search text is unchanged.
   */
  server = $state<{ query: string; state: "searching" | "done"; found: number } | null>(null);
  /** The server search fetched mail that must leave the cache when the search closes. */
  #serverOpen = false;
  /** Conversations opened from server results whose other messages were fetched already. */
  #fetchedConversations = new Set<string>();
  /** What the list shows (the sidebar, g i / g e / g t / g h / g s / g a / g #). */
  mailbox = $state<MailView>("inbox");
  /** The custom folder showing, when `mailbox` is "folder", or the label when it's "label". */
  folderId = $state<number | null>(null);
  /** Folders to open or move mail to, and Gmail labels, in every signed-in account. */
  folders = $state.raw<MailFolder[]>([]);
  /** The folder or label showing, if one is. */
  shownFolder = $derived(this.#inFolder ? (this.folders.find((f) => f.id === this.folderId && !!f.label === (this.mailbox === "label")) ?? null) : null);
  /** The conversations the move picker acts on (one, or a selection). */
  moveTargets = $state.raw<ThreadRow[]>([]);

  threads = $state.raw<ThreadRow[]>([]);
  selected = $state(0);
  /**
   * A conversation opened from outside the list (Recent Opens: archived, another split,
   * older than the cache window). While set, it's what the reader shows and acts on.
   */
  pinned = $state.raw<ThreadRow | null>(null);
  current = $derived(this.pinned ?? this.threads[this.selected] ?? null);
  recent = $state.raw<RecentOpen[]>([]);
  /** Conversations selected for acting on together (x, Shift+J/K, Ctrl+A), by `selection.keyOf`. */
  checked = $state.raw<Set<string>>(new Set());

  view = $state<View>("list");
  overlay = $state<Overlay>(null);
  /** The Settings page showing (kept between openings, so Ctrl+, returns to it). */
  settingsPage = $state<SettingsPage>("accounts");
  /** The Help page showing (kept between openings, like Settings). */
  helpPage = $state<HelpPage>("getting-started");
  thread = $state.raw<MessageRow[]>([]);
  /** Conversation that `thread` belongs to; lags `current` while a thread loads. */
  threadFor = $state<string | null>(null);
  /** And whose: a conversation can be in two mailboxes, yours and a shared one. */
  threadAccount = $state<number | null>(null);
  /** The meeting invite in the open conversation, if any (for the RSVP card and y/m/n). */
  invite = $state.raw<Invite | null>(null);
  /** The mailing list the open conversation's newest received message came from, if any. */
  list = $state.raw<MailingList | null>(null);
  /** The list the Unsubscribe dialog asks about. */
  leaving = $state.raw<MailingList | null>(null);
  #inviteSeq = 0;
  /** Invite messages whose lookup failed: list refreshes and reopening retry them without toasting again. */
  #inviteFailed = new Set<number>();
  /** Messages of the open conversation shown in full; the rest are one line each. */
  expanded = $state.raw<Set<number>>(new Set());
  /** The message you've stepped to (. and ,) or opened: the one r, a and f answer. */
  focusedId = $state<number | null>(null);
  /** Bumped to bring that message into view. */
  focusTick = $state(0);
  /** Blocked senders, muted conversations, and senders whose pictures always load. */
  rules = $state.raw<MailRules>({ blocked: [], blockedIn: [], images: [], muted: [] });
  #blocked = $derived(new Set(this.rules.blocked));
  #blockedIn = $derived(new Set(this.rules.blockedIn.map((b) => `${b.accountId}:${b.address}`)));
  #images = $derived(new Set(this.rules.images));
  #muted = $derived(new Set(this.rules.muted.map(selection.keyOf)));
  /** Remote images allowed for the open conversation. */
  imagesFor = $state<string | null>(null);
  /** The open conversation's quoted text shows (q), rather than being folded away. */
  quotesFor = $state<string | null>(null);

  #composer = $state<ComposerState | null>(null);
  /** The open composer. Closing it, or opening another, keeps what's in it as a draft
   * (or, when there's nothing worth keeping, throws it away with its files). Sending and
   * discarding go round this (see `send`, `discardComposer`). */
  get composer(): ComposerState | null {
    return this.#composer;
  }
  set composer(next: ComposerState | null) {
    const prev = this.#composer;
    this.#composer = next;
    if (prev && prev !== next) this.#putAway(prev, next);
  }
  /** Saved drafts, most recently edited first. */
  drafts = $state.raw<SavedDraft[]>([]);
  /** Draft saves and deletes, one at a time and in order (a new draft's id must be known
   * before the next save of it). */
  #draftOps: Promise<unknown> = Promise.resolve();
  /** The composer being sent: it mustn't be saved as a draft again meanwhile. */
  #sending: ComposerState | null = null;
  /** Files the composer is still handing to Rust: sending waits for them. */
  pendingFiles = $state(0);
  /** Focus is inside the composer (set by the composer). */
  #composerFocused = $state(false);
  get composerFocused(): boolean {
    return this.#composerFocused;
  }
  set composerFocused(on: boolean) {
    this.#composerFocused = on;
    if (on && this.#composer) this.#written.add(this.#composer);
  }
  /** Composers the cursor has been in: not a draft that's only showing. */
  #written = new WeakSet<ComposerState>();
  /** Bumped to put the cursor in the open composer (r on a conversation whose draft is showing). */
  composerFocusTick = $state(0);
  /** Composers that have sat under their conversation: leaving it puts them away. */
  #wasInline = new WeakSet<ComposerState>();
  /** The conversation whose draft was closed while it showed: not shown again until it's left. */
  #dismissed: string | null = null;
  /** Composer snippets (;name). */
  snippets = $state.raw<Snippet[]>([]);
  /** Per-account signatures, by address. */
  signatures = $state.raw<Signature[]>([]);
  /** Snoozed conversations, soonest back first. */
  snoozed = $state.raw<SnoozedThread[]>([]);
  /** The conversations the snooze picker acts on (one, or a selection). */
  snoozeTargets = $state.raw<ThreadRow[]>([]);
  /** Messages scheduled to send later, soonest first. */
  scheduled = $state.raw<QueuedSend[]>([]);
  /** The send that `z` takes back while its toast is up. */
  #lastSend: { id: number; until: number } | null = null;
  /** Things done since then that undo takes back first. */
  #sinceSend = 0;
  toast = $state<Toast | null>(null);
  outbox = $state<OutboxStatus>({ pending: 0, failed: 0, lastError: null });
  /** True once changes have been waiting a while (slow or offline); routine 2s sends stay quiet. */
  outboxSlow = $state(false);
  sync = $state<SyncStatus>({ state: "idle", message: null });
  error = $state<string | null>(null);

  /**
   * Bumped by every list reload. Responses that come back after a newer reload started are
   * dropped, so fast Tab presses can't leave one split's mail showing under another's tab.
   */
  #listSeq = 0;
  #exhausted = $state(false);
  #loadingMore: Promise<void> | null = null;
  #refreshTimer: ReturnType<typeof setTimeout> | undefined;
  #prefetchTimer: ReturnType<typeof setTimeout> | undefined;
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  #searchTimer: ReturnType<typeof setTimeout> | undefined;
  #slowTimer: ReturnType<typeof setTimeout> | undefined;
  #toastAt = 0;
  /** Bumped when you navigate back; an open() still loading then doesn't take you back in. */
  #navSeq = 0;
  #dwellTimer: ReturnType<typeof setTimeout> | undefined;

  /** Preview layout: list on the left, the selected conversation beside it. A phone has room for one. */
  get previewing(): boolean {
    return !layout.compact && this.boot?.preferences.layout === "preview";
  }

  /**
   * A reply or forward whose conversation is on screen is written inline, under the
   * messages it answers. Anything else (new mail, or the conversation isn't showing)
   * opens as a dialog.
   */
  /**
   * The composer has the keyboard: a dialog always; one under its conversation only while
   * focus is in it, so j/k, e and Esc still work in the reader around a draft. Anything
   * over it (an event from a clicked reminder, then Help) takes the keyboard: Ctrl+Enter saves
   * the event, and mustn't send what's underneath. Not the palette, which lists Send.
   */
  get composerActive(): boolean {
    return !!this.composer && (this.overlay === null || this.overlay === "palette") && (!this.composerInline || this.composerFocused);
  }

  /**
   * Keeps a reply with its conversation (an effect calls this whenever the screen changes):
   * leaving the conversation puts its reply away as a draft, rather than popping it out over
   * everything; coming back shows it under the messages again, without taking focus.
   */
  followScreen() {
    const c = this.#composer;
    const t = this.current;
    const showing = !!t && t.draftId === undefined && this.#shows(t) && (this.view === "reader" || (this.view === "list" && this.previewing));
    const here = showing ? `${t!.accountId}:${t!.conversationId}` : null;
    if (this.#dismissed !== here) this.#dismissed = null;
    if (c) {
      if (this.composerInline) this.#wasInline.add(c);
      else if (this.#wasInline.has(c)) {
        this.#composer = null;
        this.composerFocused = false;
        this.#putAway(c, null, { quiet: true });
      }
      return;
    }
    if (!showing || this.#dismissed === here) return;
    // Being thrown away: the list may have it still.
    if ([...this.#discarding].some((x) => x.accountId === t!.accountId && x.conversationId === t!.conversationId)) return;
    const d = this.draftFor(t!.accountId, t!.conversationId);
    if (!d) return;
    const shown: ComposerState = { ...d.draft, accountId: d.accountId, draftId: d.id, focus: false };
    this.#composer = shown;
    lastSaved.set(this.#composer!, JSON.stringify([shown.accountId, draftDoc(shown)]));
  }

  #showing(t: ThreadRow) {
    this.threadFor = t.conversationId;
    this.threadAccount = t.accountId;
  }

  /** The conversation that's loaded is this one, in this mailbox. */
  #shows(t: { accountId: number; conversationId: string | null }): boolean {
    return this.threadFor !== null && this.threadFor === t.conversationId && this.threadAccount === t.accountId;
  }

  /** Waits for the conversation you've gone to: what's loaded is still the one before it for a
   * moment. False when none is on screen, or it doesn't come. */
  async whenOpen(): Promise<boolean> {
    for (let i = 0; i < 60; i++) {
      if (!this.current || !this.#onScreen) return false;
      if (this.#shows(this.current)) return true;
      await new Promise((r) => setTimeout(r, 50));
    }
    return false;
  }

  /** Puts the cursor in the open composer. */
  focusComposer() {
    this.composerFocusTick++;
  }

  get composerInline(): boolean {
    const c = this.composer;
    return (
      !!c &&
      // A reply, a forward, or a draft that answers this conversation (one started in Outlook).
      c.conversationId !== null &&
      this.#shows(c) &&
      same(this.current, c) &&
      (this.view === "reader" || (this.view === "list" && this.previewing))
    );
  }

  setOutbox(s: OutboxStatus) {
    this.outbox = s;
    if (s.pending === 0) {
      clearTimeout(this.#slowTimer);
      this.#slowTimer = undefined;
      this.outboxSlow = false;
    } else if (this.#slowTimer === undefined && !this.outboxSlow) {
      this.#slowTimer = setTimeout(() => {
        this.#slowTimer = undefined;
        this.outboxSlow = this.outbox.pending > 0;
      }, 4000);
    }
  }

  /** Everything in the list is loaded (no more pages). */
  get listComplete(): boolean {
    return this.#exhausted;
  }

  /** The list includes the server search's results (the search text it ran for is unchanged). */
  get #withServer(): boolean {
    return this.search !== null && this.server?.state === "done" && this.server.query === this.search;
  }

  /** "Search the server" is on offer: there's search text and no server search for it yet. */
  get canSearchServer(): boolean {
    return !!this.search?.trim() && this.server?.query !== this.search;
  }

  /** Query and scope behind the current list. */
  get listQuery(): { mailbox: Mailbox | null; query: string; split: number | null; folderId?: number | null; labelId?: number | null } {
    // Search covers all mail.
    if (this.search !== null) return { mailbox: null, query: this.search, split: null };
    if (this.mailbox === "folder") return { mailbox: null, query: "", split: null, folderId: this.folderId };
    if (this.mailbox === "label") return { mailbox: null, query: "", split: null, labelId: this.folderId };
    // The unified inbox of every signed-in account, by split tab.
    if (this.mailbox === "inbox") return { mailbox: "inbox", query: "", split: this.splitIndex };
    return { mailbox: this.mailbox === "scheduled" || this.mailbox === "drafts" ? null : this.mailbox, query: "", split: null };
  }

  /**
   * Snoozed lists soonest back first, each row with its time; Scheduled holds sends, not
   * conversations. Both load whole, not page by page.
   */
  /** The list shows drafts among conversations: the Inbox's own tab, not a split or search. */
  get #draftRowsHere(): boolean {
    return this.search === null && this.mailbox === "inbox" && this.splitIndex === 0;
  }

  #mergeDrafts(rows: ThreadRow[], complete: boolean): ThreadRow[] {
    if (!this.#draftRowsHere) return rows.filter((r) => r.draftId === undefined);
    return withDraftRows(rows, this.drafts.filter((d) => !this.hiddenIds.includes(d.accountId)), complete);
  }

  /** What the list is called, for headers. */
  get title(): string {
    if (this.mailbox === "folder" || this.mailbox === "label") return this.shownFolder?.name ?? (this.mailbox === "label" ? "Label" : "Folder");
    return MAILBOX_TITLES[this.mailbox];
  }

  /** Conversations in the list (not the drafts shown among them). */
  get conversationCount(): number {
    return this.threads.filter((t) => t.draftId === undefined).length;
  }

  /** The draft that answers a conversation (a reply or forward, from here or elsewhere). */
  draftFor(accountId: number, conversationId: string): SavedDraft | undefined {
    return this.drafts.find((d) => d.accountId === accountId && d.draft.conversationId === conversationId);
  }

  get #special(): "snoozed" | "scheduled" | "drafts" | null {
    return this.search === null && (this.mailbox === "snoozed" || this.mailbox === "scheduled" || this.mailbox === "drafts") ? this.mailbox : null;
  }

  async #rows(count: number): Promise<ThreadRow[]> {
    if (this.#special === "scheduled") {
      await this.refreshScheduled();
      return [];
    }
    if (this.#special === "drafts") {
      await this.refreshDrafts();
      return [];
    }
    if (this.#special === "snoozed") {
      const all = await api.listSnoozed();
      this.snoozed = all;
      return all.filter((t) => !this.hiddenIds.includes(t.accountId));
    }
    const { mailbox, query, split, folderId, labelId } = this.listQuery;
    // One query returns at most LIST_MAX rows; a list loaded further (Ctrl+A) reloads in chunks.
    const out: ThreadRow[] = [];
    let cursor: { sortAt: string; messageId: number } | null = null;
    while (out.length < count) {
      const n = Math.min(LIST_MAX, count - out.length);
      const rows = await api.listThreads(mailbox, query, split, cursor, n, this.hiddenIds, this.#withServer, folderId, labelId);
      out.push(...rows);
      const last = rows.at(-1);
      if (rows.length < n || !last) break;
      cursor = { sortAt: last.sortAt, messageId: last.messageId };
    }
    return out;
  }

  /**
   * The view conversations are opened from, for the reader: from Trash and Junk they show
   * their deleted or junk messages; elsewhere those stay hidden.
   */
  get #openedFrom(): Mailbox | null {
    return this.search === null && (this.mailbox === "trash" || this.mailbox === "junk") ? this.mailbox : null;
  }

  /** The custom folder whose list is being acted on: archiving or snoozing takes its mail too. */
  get #viewedFolder(): number | null {
    return this.search === null && this.mailbox === "folder" && !this.pinned ? this.folderId : null;
  }

  /**
   * What `e`, `#` and `!` do here: in Done and Trash `e` and `#` bring mail back to the
   * inbox; in Junk `e` and `!` mean "not spam".
   */
  triageFor(action: "archive" | "trash" | "spam"): Action {
    // Search results, and a conversation from Recent Opens, aren't in the mailbox behind them.
    if (this.search !== null || this.pinned) return action;
    if (this.mailbox === "snoozed" && action === "archive") return "archiveSnoozed";
    if (this.mailbox === "junk") return action === "trash" ? "trash" : "notSpam";
    if (this.mailbox === "done" && action === "archive") return "moveToInbox";
    if (this.mailbox === "trash" && action !== "spam") return "moveToInbox";
    return action;
  }

  /** Chat has a window of its own, which takes a desktop. */
  hasChat = isDesktop();
  openChat() {
    chatApi.open().catch((e) => this.showToast({ text: String(e), error: true }));
  }

  /** Opens Help (the user docs), at `page` if given. */
  openHelp(page?: HelpPage) {
    if (page) this.helpPage = page;
    this.overlay = "docs";
  }

  /** Opens Settings, at `page` if given (else where it was last left). */
  openSettings(page?: SettingsPage) {
    if (page) this.settingsPage = page;
    this.overlay = "settings";
  }

  async init() {
    try {
      this.boot = await api.bootstrap();
      this.refreshElsewhere();
      this.refreshFolders();
      this.refreshRules();
      api.listSnippets().then((s) => (this.snippets = s)).catch(() => {});
      api.listSignatures().then((s) => (this.signatures = s)).catch(() => {});
      calendar.setWeekStartsOn(this.boot.preferences.weekStartsOn);
      await this.loadFolder();
    } catch (e) {
      this.error = String(e);
    }
  }

  async loadFolder() {
    if (!this.account) {
      this.folder = null;
      this.threads = [];
      this.splits = [];
      this.view = "list";
      return;
    }
    const folders = await api.listFolders(this.account.id);
    this.folder = folders.find((f) => f.role === "inbox") ?? null;
    await this.refresh();
  }

  /** Accounts another PC syncs that aren't here (Settings → Accounts offers them). */
  elsewhere = $state<ElsewhereAccount[]>([]);

  async refreshElsewhere() {
    this.elsewhere = await settingsSyncApi.elsewhere().catch(() => []);
  }

  /** Settings another device changed (settings sync): shows their new values. */
  async reloadSettings(keys: string[]) {
    if (!this.boot) return;
    if (keys.some((k) => /^(account|shared_mailbox):/.test(k))) {
      // An account added on another PC is offered here (once, as it arrives); one signed out
      // everywhere has gone from this PC too.
      const before = new Set(this.elsewhere.map((a) => `${a.provider}:${a.email}`));
      await this.init();
      const key = (a: ElsewhereAccount) => (a.provider === "shared" ? `shared_mailbox:${a.email}` : `account:${a.provider}:${a.email}`);
      const arrived = this.elsewhere.filter((a) => !before.has(`${a.provider}:${a.email}`) && keys.includes(key(a)));
      if (arrived.length) {
        const who = arrived.length === 1 ? arrived[0].email : `${arrived.length} accounts`;
        this.showToast({ text: `${who} ${arrived.length === 1 ? "is" : "are"} on your other PC. ${arrived.every((a) => a.provider === "shared") ? "Add" : "Sign in"} here from Settings → Accounts.` });
      }
      return;
    }
    const { preferences } = await api.bootstrap();
    this.boot = { ...this.boot, preferences };
    calendar.setWeekStartsOn(preferences.weekStartsOn);
    if (keys.some((k) => k.startsWith("snippet:"))) this.snippets = await api.listSnippets();
    if (keys.some((k) => k.startsWith("signature:"))) this.signatures = await api.listSignatures();
    if (keys.some((k) => /^(blocked_sender|blocked_in|image_sender|muted):/.test(k))) this.refreshRules();
    if (keys.some((k) => k.startsWith("split:"))) await this.refresh();
  }

  /** Called on every `mail-changed` event; coalesces bursts during initial sync. */
  scheduleRefresh() {
    clearTimeout(this.#refreshTimer);
    this.#refreshTimer = setTimeout(() => {
      if (this.account) this.refresh();
      else this.loadFolder();
      this.refreshSnoozed();
      this.refreshFolders();
    }, REFRESH_DEBOUNCE_MS);
  }

  async setPreference<K extends keyof Preferences>(key: K, value: Preferences[K]) {
    if (!this.boot) return;
    const preferences = { ...this.boot.preferences, [key]: value };
    this.boot = { ...this.boot, preferences };
    if (key === "weekStartsOn") calendar.setWeekStartsOn(value as number);
    await api.setPreferences(preferences);
  }

  /** How large messages are shown, in percent. */
  get zoom(): number {
    return this.boot?.preferences.messageZoom ?? 100;
  }

  setZoom(zoom: number) {
    if (zoom !== this.zoom) void this.setPreference("messageZoom", zoom);
    this.showToast({ text: `Messages at ${zoom}%` });
  }

  zoomBy(by: 1 | -1) {
    this.setZoom(stepZoom(this.zoom, by));
  }

  async setHideEmptySplits(hide: boolean) {
    await this.setPreference("hideEmptySplits", hide);
  }

  toggleRightPane() {
    this.setPreference("showRightPane", !(this.boot?.preferences.showRightPane ?? true));
  }

  /** `0`: show the calendar in the right pane, or go back to Recent Opens if it's showing. */
  async toggleCalendarPane() {
    const p = this.boot?.preferences;
    if (!p) return;
    if (!p.showRightPane || p.rightPaneTab !== "calendar") {
      await this.setPreference("showRightPane", true);
      await this.setPreference("rightPaneTab", "calendar");
    } else {
      await this.setPreference("rightPaneTab", "recent");
    }
  }

  /** A reload in flight: a page loaded meanwhile would land on a list it's about to replace. */
  #refreshing: Promise<unknown> = Promise.resolve();

  /** Reloads everything currently loaded, keeping the selection on the same conversation. */
  refresh(): Promise<void> {
    const run = this.#reload();
    this.#refreshing = run.catch(() => {});
    return run;
  }

  async #reload(): Promise<void> {
    if (!this.account) return;
    const seq = ++this.#listSeq;
    const folderForSplits = null; // split tabs count the unified inbox
    const count = Math.max(PAGE, this.threads.length);
    const view = this.#viewKey;
    const tab = this.splits[this.splitIndex];
    let [splits, rows, recent] = await Promise.all([
      api.listSplits(folderForSplits, this.hiddenIds),
      this.#rows(count),
      api.recentOpens(),
    ]);
    if (seq !== this.#listSeq) return;
    // The selection as it is now, not when the refresh started: j/k pressed while it was in
    // flight (a sync landing mid-navigation) must not be undone.
    const keep = this.current;
    this.#listed = view;
    this.recent = recent;
    this.splits = splits;
    if (tab && splitKey(splits[this.splitIndex]) !== splitKey(tab)) {
      // A shared mailbox's tab came or went before it, or it's the one that went: the list just
      // loaded is another tab's.
      const at = splits.findIndex((s) => splitKey(s) === splitKey(tab));
      if (at < 0) {
        this.selected = 0;
        // What was open went with it: not on to a conversation nobody chose.
        if (this.view === "reader" && !this.pinned) this.view = "list";
      }
      this.splitIndex = Math.max(0, at);
      return this.#reload();
    }
    if (this.splitIndex >= splits.length) this.splitIndex = 0;
    this.#exhausted = this.#special !== null || rows.length < count;
    rows = this.#mergeDrafts(rows, this.#exhausted);
    this.threads = rows;
    this.checked = selection.prune(this.checked, rows);
    const idx = keep ? rows.findIndex((t) => t.accountId === keep.accountId && t.conversationId === keep.conversationId) : -1;
    this.selected = idx >= 0 ? idx : Math.min(this.selected, Math.max(0, rows.length - 1));
    this.#schedulePrefetch();
    const cur = this.current;
    if (this.view === "reader" || this.previewing) {
      if (!cur) {
        this.view = "list";
        this.thread = [];
        this.threadFor = null;
        this.invite = null;
      } else {
        const thread = await api.getThread(cur.accountId, cur.conversationId, this.#openedFrom);
        if (seq !== this.#listSeq) return;
        this.thread = thread;
        this.#showing(cur);
        this.#loadInvite();
        this.#loadList();
      }
    }
  }

  /** Loads the next page (or waits for the one already loading). */
  loadMore(): Promise<void> {
    if (this.#loadingMore) return this.#loadingMore;
    if (!this.account || this.#exhausted) return Promise.resolve();
    const run = (async () => {
      // After a reload already under way, so the page follows the list it produces.
      await this.#refreshing;
      const last = this.threads.findLast((t) => t.draftId === undefined);
      if (this.#exhausted || !last) return;
      const seq = this.#listSeq;
      const { mailbox, query, split, folderId, labelId } = this.listQuery;
      const rows = await api.listThreads(mailbox, query, split, { sortAt: last.sortAt, messageId: last.messageId }, PAGE, this.hiddenIds, this.#withServer, folderId, labelId);
      if (seq !== this.#listSeq) return; // the list was reloaded meanwhile
      this.#exhausted = rows.length < PAGE;
      this.threads = this.#mergeDrafts([...this.threads, ...rows], this.#exhausted);
    })().finally(() => (this.#loadingMore = null));
    this.#loadingMore = run;
    return run;
  }

  // ---------- selecting several conversations ----------

  /** The selected conversations, in list order. Only the list acts on them, not the reader. */
  get batch(): ThreadRow[] {
    return this.view === "list" ? selection.pick(this.checked, this.threads) : [];
  }

  /** e, #, u, s and h act on the selection rather than the cursor's conversation. */
  get batching(): boolean {
    return this.batch.length > 0;
  }

  clearChecked() {
    if (this.checked.size) this.checked = new Set();
  }

  /** x: selects the cursor's conversation, or takes it out of the selection. */
  toggleChecked(index = this.selected) {
    const t = this.threads[index];
    if (!t) return;
    if (t.draftId !== undefined) return this.showToast({ text: "That's a draft: Enter opens it, # discards it" });
    this.checked = selection.toggle(this.checked, t);
  }

  /** Shift+J / Shift+K: selects the cursor's conversation and the next (previous) one, moving onto it. */
  extendChecked(delta: 1 | -1) {
    if (!this.threads.length) return;
    const from = this.selected;
    const to = Math.max(0, Math.min(from + delta, this.threads.length - 1));
    this.checked = selection.addRange(this.checked, this.threads, from, to);
    this.move(to - from);
  }

  /** Shift+click: selects everything from the cursor to `index`, moving the cursor there. */
  checkRangeTo(index: number) {
    this.checked = selection.addRange(this.checked, this.threads, this.selected, index);
    this.select(index);
  }

  /** Ctrl+A: every conversation in the view, loading the rest of the list first. */
  async checkAll() {
    // Background reloads (a sync, the last action's own) may land meanwhile; only leaving
    // the view stops it.
    const view = this.#viewKey;
    for (let i = 0; i < 10_000 && !this.#exhausted && this.threads.length && view === this.#viewKey; i++) {
      await this.loadMore();
    }
    await this.#refreshing;
    if (view !== this.#viewKey) return;
    this.checked = selection.all(this.threads);
  }

  /** The view (`#viewKey`) the rows in the list came from: it lags while another loads, or
   * while you type a search. */
  #listed = $state<string | null>(null);

  /** What the list shows; a change means another view. */
  get #viewKey(): string {
    return JSON.stringify([this.mailbox, this.folderId, this.splitIndex, this.search, this.hiddenIds]);
  }

  /** Acts on every selected conversation as one undo step. */
  async #actOnBatch(rows: ThreadRow[], action: Action) {
    const place = this.#place();
    try {
      const out = await api.threadsAction(rows.map(ref), action, this.#viewedFolder);
      const removal = REMOVALS.includes(action);
      // Those leave the list; read and flag keep the selection, so u then e works.
      if (removal) this.checked = new Set();
      this.showToast(out.label ? { text: out.label, undo: true } : { text: "Nothing to change" });
      await this.refresh();
      if (removal) await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** e and # from the keyboard: the selection if there is one, else the current conversation. */
  async triage(action: Action) {
    const rows = this.batch;
    if (rows.length) return this.#actOnBatch(rows, action);
    return this.act(action);
  }

  select(index: number) {
    this.#movedOn++;
    this.pinned = null;
    if (!this.threads.length) return;
    this.selected = Math.max(0, Math.min(index, this.threads.length - 1));
    if (this.selected >= this.threads.length - LOAD_AHEAD) this.loadMore();
    this.#schedulePrefetch();
    if (this.view === "reader") this.open();
    else if (this.previewing) this.preview();
  }

  move(delta: number) {
    this.select(this.selected + delta);
  }

  async open() {
    const t = this.current;
    if (!t) return;
    this.clearChecked(); // the reader acts on the one conversation it shows
    if (t.draftId !== undefined) return this.#openDraftRow(t.draftId);
    const nav = this.#navSeq;
    // Load the thread first (a local query) so the reader never flashes empty or stale.
    const rows = await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
    if (!same(this.current, t)) return;
    // Esc (back to the list) while it loaded wins: don't reopen the reader behind it.
    if (nav !== this.#navSeq) return;
    this.thread = rows;
    this.#showing(t);
    this.#loadInvite();
    this.#loadList();
    this.view = "reader";
    this.#fetchRestOfConversation(t);
    api.recordOpen(t.accountId, t.conversationId).then(async () => (this.recent = await api.recentOpens()));
    // Opening a conversation reads it, like every mail client; not worth an undo entry.
    if (t.unreadCount > 0) this.act("markRead", { undoable: false, quiet: true });
  }

  /** Mouse: click a row to open it (in the preview layout, to preview it). */
  async openAt(index: number) {
    this.#movedOn++;
    this.pinned = null;
    this.clearChecked(); // a plain click shows that one conversation
    this.selected = Math.max(0, Math.min(index, this.threads.length - 1));
    if (this.previewing && this.view === "list") await this.preview();
    else await this.open();
  }

  /**
   * Shows the selected conversation in the reading pane. It's only marked read (and added
   * to Recent Opens) after PREVIEW_DWELL_MS, so skimming past with j doesn't read everything.
   */
  async preview() {
    clearTimeout(this.#dwellTimer);
    const t = this.current;
    if (!t || t.draftId !== undefined) {
      this.thread = [];
      this.threadFor = null;
      this.invite = null;
      return;
    }
    const rows = await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
    if (!same(this.current, t)) return;
    this.thread = rows;
    this.#showing(t);
    this.#loadInvite();
    this.#loadList();
    this.#fetchRestOfConversation(t);
    this.#dwellTimer = setTimeout(() => {
      // A selection covers the reading pane: the conversation wasn't on screen.
      if (!same(this.current, t) || !this.previewing || this.batching) return;
      api.recordOpen(t.accountId, t.conversationId).then(async () => (this.recent = await api.recentOpens()));
      if (t.unreadCount > 0) this.act("markRead", { undoable: false, quiet: true });
    }, PREVIEW_DWELL_MS);
  }

  async toggleLayout() {
    const next = this.previewing ? "list" : "preview";
    await this.setPreference("layout", next);
    this.view = "list";
    this.pinned = null;
    if (next === "preview") await this.preview();
    else clearTimeout(this.#dwellTimer);
  }

  /** Opens a Recent Opens entry: selects it in the list if it's there, else pins it. */
  async openRecent(r: RecentOpen | ThreadRow) {
    await this.endSearch(); // its results aren't the mailbox's list
    const index = this.threads.findIndex((t) => t.conversationId === r.conversationId && t.accountId === r.accountId);
    if (index >= 0) return this.openAt(index);
    this.#movedOn++;
    this.pinned = r;
    await this.open();
  }

  /** `1` / the rail: back to mail from wherever you are (the calendar, the reader stays). */
  showMail() {
    if (this.view !== "calendar") return;
    this.view = "list";
    this.#unpin();
  }

  /** Lets go of a conversation from Recent Opens: the reading pane is the list's again. */
  #unpin() {
    if (!this.pinned) return;
    this.pinned = null;
    if (this.previewing && this.view === "list") this.preview();
  }

  /** q: shows the earlier messages that replies in the open conversation repeat, or folds them away. */
  toggleQuotes() {
    this.quotesFor = this.quotesFor === this.threadFor ? null : this.threadFor;
  }

  back() {
    this.#navSeq++;
    this.#movedOn++;
    this.view = "list";
    this.focusedId = null;
    this.#unpin();
    // In the list layout the invite is no longer on screen. An invite lookup still in
    // flight (e.g. from the refresh after an RSVP) mustn't bring it back afterwards.
    if (!this.previewing) {
      this.#inviteSeq++;
      this.invite = null;
      calendar.clearContext();
    }
  }

  // ---------- splits and search ----------

  /** Shows a mailbox (Inbox opens on the tab you were on), or the custom folder or label `folderId`. */
  async goTo(mailbox: MailView, folderId = mailbox === "folder" || mailbox === "label" ? this.folderId : null) {
    // Without one it would be all mail, under the wrong name.
    if ((mailbox === "folder" || mailbox === "label") && folderId === null) mailbox = "inbox";
    this.#leaveView();
    this.clearChecked();
    this.search = null;
    this.#closeServerSearch();
    this.pinned = null;
    if (this.mailbox !== mailbox || this.folderId !== folderId) {
      // Drop the old list at once: a key pressed before the new one loads (e, #) must not
      // act on a conversation from the mailbox you just left.
      this.threads = [];
      this.selected = 0;
    }
    this.mailbox = mailbox;
    this.folderId = folderId;
    this.view = "list";
    await this.refresh();
    if (this.previewing) await this.preview();
  }

  async switchSplit(index: number) {
    if (!this.splits.length) return;
    this.#leaveView();
    this.search = null;
    this.clearChecked();
    this.#closeServerSearch();
    this.mailbox = "inbox";
    this.folderId = null;
    this.splitIndex = (index + this.splits.length) % this.splits.length;
    this.selected = 0;
    this.view = "list";
    await this.refresh();
  }

  /** Next/previous visible tab (Tab / Shift+Tab). */
  async cycleSplit(step: 1 | -1) {
    const vis = this.visibleSplits;
    if (!vis.length) return;
    const pos = vis.indexOf(this.splitIndex);
    const next = vis[(pos + step + vis.length) % vis.length];
    await this.switchSplit(next);
  }


  /** To another list: what you did in the conversation on screen stays behind. */
  #leaveView() {
    this.#movedOn++;
    this.focusedId = null;
    // Images were loaded for what was on screen; in Junk the conversation can hold others.
    this.imagesFor = null;
  }

  startSearch() {
    this.#leaveView();
    this.search = this.search ?? "";
    this.view = "list";
  }

  setSearch(text: string) {
    this.search = text;
    this.clearChecked();
    // Other words: back to local results until the server is searched for them.
    if (this.server && this.server.query !== text) this.server = null;
    clearTimeout(this.#searchTimer);
    this.#searchTimer = setTimeout(() => {
      this.selected = 0;
      this.refresh();
    }, 120);
  }

  async endSearch() {
    if (this.search === null) return;
    this.search = null;
    this.clearChecked();
    this.#closeServerSearch();
    this.selected = 0;
    await this.refresh();
  }

  /**
   * Searches the server for the search text (mail outside the cache window). The results
   * join the list, newest first among the local matches.
   */
  async searchServer() {
    const query = this.search;
    if (query === null || !query.trim() || this.server?.query === query) return;
    this.server = { query, state: "searching", found: 0 };
    this.#serverOpen = true;
    this.#fetchedConversations.clear();
    try {
      const out = await api.searchServer(query, this.hiddenIds);
      if (this.server?.query !== query || this.search !== query) return;
      this.server = { query, state: "done", found: out.found };
      if (out.failed.length) this.showToast({ text: `Couldn't search ${out.failed.join(", ")}`, error: true });
      await this.refresh();
    } catch (e) {
      if (this.server?.query === query) this.server = null;
      this.showToast({ text: String(e), error: true });
    }
  }

  /** The search closed: what the server search fetched leaves the cache. */
  #closeServerSearch() {
    this.server = null;
    this.#fetchedConversations.clear();
    if (!this.#serverOpen) return;
    this.#serverOpen = false;
    api.clearServerSearch().catch(() => {});
  }

  /**
   * A conversation opened from server results: its other messages may be outside the cache
   * window too, so fetch them (once) and show them when they come.
   */
  async #fetchRestOfConversation(t: ThreadRow) {
    const key = `${t.accountId}:${t.conversationId}`;
    if (!this.#withServer || this.#fetchedConversations.has(key)) return;
    this.#fetchedConversations.add(key);
    try {
      if (!(await api.fetchSearchConversation(t.accountId, t.conversationId))) return;
      if (!this.#shows(t) || !same(this.current, t)) return;
      this.thread = await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
    } catch {
      // Offline or the server said no: the messages found still show; try again next open.
      this.#fetchedConversations.delete(key);
    }
  }

  // ---------- triage ----------

  async act(action: Action, { undoable = true, quiet = false } = {}) {
    const t = this.current;
    if (!t) return;
    if (t.draftId !== undefined) {
      if (action === "trash") await this.deleteDraft(t.draftId);
      else this.showToast({ text: "That's a draft: Enter opens it, # discards it" });
      return;
    }
    const place = this.#place();
    try {
      const out = await api.threadAction(t.accountId, t.conversationId, action, undoable, this.#viewedFolder);
      if (out.label && !quiet) this.showToast({ text: out.label, undo: undoable });
      // mail-changed triggers the refresh; do it now too so the list never lags a keypress.
      await this.refresh();
      if (REMOVALS.includes(action)) await this.#afterRemoval(place, out.changed > 0);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** Counts the times you've gone somewhere: an action still under way then leaves you there. */
  #movedOn = 0;

  /** Where you are, before an action that may take conversations out of the list. */
  #place(): Place {
    const { current, pinned } = this;
    return {
      movedOn: this.#movedOn,
      pinned,
      current: current && selection.keyOf(current),
      above: pinned ? [] : this.threads.slice(0, this.selected).filter((t) => t.draftId === undefined).map(selection.keyOf).reverse(),
    };
  }

  #indexOf(key: string | null | undefined): number {
    return key ? this.threads.findIndex((t) => selection.keyOf(t) === key) : -1;
  }

  /**
   * An action that takes conversations out of the list (archived, deleted, snoozed) is done.
   * If the current one went, go where Settings → Mail says: the next one, the one before
   * (`place`, from before), or, in the reader, the list. If it's still listed (All mail, a
   * search), only "the list" goes anywhere. A pinned conversation (opened from Recent Opens
   * or Snoozed) always returns to the list. `changed`: the action did something.
   */
  async #afterRemoval(place: Place, changed = true) {
    if (place.movedOn !== this.#movedOn) return; // you've gone somewhere yourself meanwhile
    const then = this.boot?.preferences.afterTriage ?? "next";
    const reading = this.view === "reader";
    if (reading && this.pinned) return this.back();
    const gone = this.#indexOf(place.current) < 0;
    if (then === "previous" && gone && !this.pinned) {
      const at = place.above.map((key) => this.#indexOf(key)).find((i) => i >= 0);
      if (at !== undefined) this.selected = at;
      else if (reading) this.back(); // it was the first: there's nothing before it
    }
    if (reading && then === "list" && (gone || changed)) this.back();
    if (this.view === "reader") {
      if (this.current) await this.open();
    } else if (this.previewing) {
      await this.preview(); // another conversation is beside the list now; restart its dwell timer
    }
  }

  /** Runs what may take the current conversation out of the list, and moves on if it did. A
   * pinned one isn't in the list: it's left if `archives`, or if nothing of it is left to show. */
  async #movingOn(archives: boolean, run: () => Promise<void>) {
    const place = this.#place();
    const was = this.#indexOf(place.current) >= 0;
    await run();
    if (place.pinned ? archives || !this.thread.length : was && this.#indexOf(place.current) < 0) await this.#afterRemoval(place);
  }

  /** ctrl+u: marks everything in the view as read, however much of it is loaded. */
  async markViewRead() {
    if (!this.#viewShown) return; // it would be about mail that isn't on screen
    const { mailbox, query, split, folderId, labelId } = this.listQuery;
    try {
      const out = await api.markViewRead(mailbox, query, split, this.hiddenIds, this.#withServer, folderId ?? null, labelId ?? null);
      this.showToast(out.label ? { text: out.label, undo: true } : { text: "Everything here is read" });
      if (out.changed) await this.refresh();
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** The list shows the view that's chosen. Not while it loads, nor with a search box still empty. */
  get #viewShown(): boolean {
    return this.#listed === this.#viewKey && this.search?.trim() !== "";
  }

  /** The view has unread mail to mark as read (as far as it's loaded, outside the inbox). */
  get hasUnread(): boolean {
    if (this.#special || !this.#viewShown) return false;
    if (this.search === null && this.mailbox === "inbox") return (this.splits[this.splitIndex]?.unread ?? 0) > 0;
    return this.threads.some((t) => t.unreadCount > 0);
  }

  // ---------- senders and conversations with a rule of their own ----------

  async refreshRules() {
    try {
      this.rules = await api.mailRules();
    } catch {}
  }

  /** In this account's mail: a shared mailbox has blocked senders of its own. */
  isBlocked(address: string | null | undefined, accountId: number | undefined = this.current?.accountId): boolean {
    if (!address) return false;
    const a = address.toLowerCase();
    return this.#isShared(accountId) ? this.#blockedIn.has(`${accountId}:${a}`) : this.#blocked.has(a);
  }

  #isShared(accountId: number | undefined): boolean {
    return !!this.boot?.accounts.find((a) => a.id === accountId)?.sharedVia;
  }

  isMuted(t: { accountId: number; conversationId: string }): boolean {
    return this.#muted.has(selection.keyOf(t));
  }

  /** Pictures never load by themselves in Junk, nor in Trash, where junk ends up: anyone can
   * put a sender you trust in From, and loading them says the message was read. */
  canTrustImages(m: MessageRow): boolean {
    return !["junkemail", "deleteditems", "sentitems"].includes(m.folderRole);
  }

  /** Whether a message's remote pictures load. */
  loadsImages(m: MessageRow): boolean {
    if (this.imagesFor !== null && this.imagesFor === this.threadFor) return true;
    return this.canTrustImages(m) && this.alwaysLoadsImages(m.fromAddress);
  }

  alwaysLoadsImages(address: string | null | undefined): boolean {
    return !!address && this.#images.has(address.toLowerCase());
  }

  /** The message whose sender B and I are about: the one you're on, else the newest received.
   * None if you're on one of your own: it would be somebody you're not looking at. */
  get senderMessage(): MessageRow | undefined {
    const focused = this.focusedMessage;
    return focused ? (this.#received(focused) ? focused : undefined) : this.thread.findLast(this.#received);
  }

  /** A conversation is on screen, with its messages: in the reader, or beside the list. */
  get #onScreen(): boolean {
    return this.view === "reader" || (this.view === "list" && this.previewing);
  }

  /** M: mutes the selection or the current conversation, or unmutes it if it's all muted. */
  async toggleMute() {
    const targets = (this.batching ? this.batch : this.current ? [this.current] : []).filter((t) => t.draftId === undefined);
    if (!targets.length) return;
    const on = !targets.every((t) => this.isMuted(t));
    await this.#movingOn(on, async () => {
      try {
        const out = await api.muteThreads(targets.map(ref), on, this.#viewedFolder);
        this.clearChecked();
        if (out.label) this.showToast({ text: on ? `${out.label}. New replies skip your inbox.` : `${out.label}. New replies come to your inbox.`, undo: true });
        await Promise.all([this.refreshRules(), this.refresh()]);
      } catch (e) {
        this.showToast({ text: String(e), error: true });
      }
    });
  }

  /** B: blocks the sender of the message you're on, or unblocks them. */
  async toggleBlock() {
    const t = this.current;
    if (!t || t.draftId !== undefined) return;
    // From the list alone the conversation isn't loaded, or was before its newest reply came.
    // The one the row shows is meant.
    if (!this.#onScreen || !this.#shows(t)) {
      const thread = await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
      if (!same(this.current, t)) return;
      const shown = thread.find((m) => m.id === t.messageId);
      return this.#block(t, shown && this.#received(shown) ? shown : thread.findLast(this.#received));
    }
    return this.#block(t, this.senderMessage);
  }

  async #block(t: ThreadRow, m: MessageRow | undefined) {
    if (!m?.fromAddress) return this.showToast({ text: this.#noSender });
    if (this.isBlocked(m.fromAddress, t.accountId)) return this.unblock(m.fromAddress, t.accountId);
    await this.#movingOn(false, async () => {
      try {
        const address = await api.blockSender(t.accountId, m.id);
        this.showToast({ text: `Blocked ${address}. Their mail goes to Junk.`, undo: true });
        await Promise.all([this.refreshRules(), this.refresh()]);
      } catch (e) {
        this.showToast({ text: String(e), error: true });
      }
    });
  }

  get #noSender(): string {
    return this.focusedMessage ? "That message is from you" : "Nobody else has written in this conversation";
  }

  /** In your own accounts, or in the shared mailbox `accountId`. */
  async unblock(address: string, accountId: number | null = null) {
    try {
      await api.unblockSender(address, accountId);
      await this.refreshRules();
      this.showToast({ text: `Unblocked ${address.toLowerCase()}. New mail from them comes to ${this.#isShared(accountId ?? undefined) ? "the" : "your"} inbox.` });
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** I: pictures from the sender of the message you're on always load from now on, or don't. */
  async toggleSenderImages(address = this.senderMessage?.fromAddress) {
    if (!address) return this.showToast({ text: this.#noSender });
    const on = !this.alwaysLoadsImages(address);
    try {
      await api.alwaysLoadImages(address, on);
      await this.refreshRules();
      // Turned off, they go from what's on screen too.
      if (!on) this.imagesFor = null;
      this.showToast({ text: on ? `Images from ${address.toLowerCase()} always load` : `Images from ${address.toLowerCase()} no longer load by themselves` });
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  // ---------- moving through the messages of a conversation ----------

  get focusedMessage(): MessageRow | undefined {
    return this.focusedId === null || !this.#onScreen ? undefined : this.thread.find((m) => m.id === this.focusedId);
  }

  /** W: the message you're on (else the newest) on Outlook's or Gmail's own site, for what
   * PeetMail doesn't do. Or its address, to give to somebody else who can see that mailbox. */
  async onTheWeb(what: "open" | "copy") {
    const t = this.current;
    if (!t || t.draftId !== undefined) return;
    const id = (this.#onScreen && this.#shows(t) ? (this.focusedMessage ?? this.thread.at(-1))?.id : undefined) ?? t.messageId;
    try {
      const url = await api.messageWebLink(id);
      if (what === "open") return await api.openExternal(url);
      await navigator.clipboard.writeText(url);
      this.showToast({ text: "Link copied" });
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** What the current conversation's account is called on the web. */
  get webName(): string {
    return this.accountOf(this.current?.accountId ?? -1)?.provider === "google" ? "Gmail" : "Outlook";
  }

  /** Where you are in the conversation: the message you're on, else the first one open. */
  get #messageIndex(): number {
    const at = this.thread.findIndex((m) => m.id === this.focusedId);
    if (at >= 0) return at;
    const open = this.thread.findIndex((m) => this.expanded.has(m.id));
    return open >= 0 ? open : this.thread.length - 1;
  }

  /** . and ,: to the next or previous message of the conversation, opening it. */
  stepMessage(delta: 1 | -1) {
    const m = this.thread[Math.max(0, Math.min(this.#messageIndex + delta, this.thread.length - 1))];
    if (!m) return;
    if (!this.expanded.has(m.id)) this.expanded = new Set([...this.expanded, m.id]);
    this.focusedId = m.id;
    this.focusTick++;
  }

  /** o: opens the message you're on, or folds it to one line. */
  toggleFocused() {
    const m = this.thread[this.#messageIndex];
    if (!m) return;
    this.focusedId = m.id;
    this.#toggleMessage(m.id);
    this.focusTick++;
  }

  /** O: opens every message, or folds all but the newest and the one you're on. */
  toggleAllMessages() {
    const all = this.thread.map((m) => m.id);
    const keep = all.filter((id, i) => i === all.length - 1 || id === this.focusedId);
    this.expanded = new Set(all.every((id) => this.expanded.has(id)) ? keep : all);
  }

  #toggleMessage(id: number): boolean {
    const next = new Set(this.expanded);
    const open = !next.delete(id);
    if (open) next.add(id);
    this.expanded = next;
    return open;
  }

  /** A click on a message's header. Opening one is going to it, unless you're writing: then
   * you're looking something up, and r still means the reply you've started. (A draft that's
   * only showing under the conversation isn't being written.) */
  clickMessage(id: number) {
    const open = this.#toggleMessage(id);
    const writing = this.composerInline && !!this.#composer && this.#written.has(this.#composer);
    if (open && this.thread.length > 1 && !writing) this.focusedId = id;
    else if (!open && this.focusedId === id) this.focusedId = null;
  }

  // ---------- folders and labels ----------

  /** What the sidebar calls the custom folders and labels there are; null when there are none. */
  foldersName = $derived.by(() => {
    const folders = this.folders.some((f) => f.role === null && !f.label);
    const labels = this.folders.some((f) => f.label);
    return folders && labels ? "Folders and labels" : labels ? "Labels" : folders ? "Folders" : null;
  });

  get #inFolder(): boolean {
    return this.mailbox === "folder" || this.mailbox === "label";
  }

  /** The labels among these ids, by name. Not the one whose mail is showing: it's on all of it. */
  labelsOf(ids: number[] | undefined, { withShown = false } = {}): MailFolder[] {
    if (!ids?.length) return [];
    const shown = !withShown && this.mailbox === "label" && this.search === null ? this.folderId : null;
    return this.folders.filter((f) => f.label && f.id !== shown && ids.includes(f.id));
  }

  async refreshFolders() {
    try {
      // How much is unread shows only where one is picked to open.
      this.folders = await api.listMailFolders(this.overlay === "folders");
    } catch {
      return;
    }
    // Deleted in Outlook or Gmail while it was open, or behind the calendar, which stays.
    if (this.#inFolder && !this.shownFolder) {
      const { view } = this;
      const switched = this.switchSplit(0);
      if (view === "calendar") this.view = view;
      await switched;
    }
  }

  /** What `g l` lists: custom folders and labels, of the accounts showing. */
  get openChoices(): MailFolder[] {
    return this.folders.filter((f) => f.role === null && !this.hiddenIds.includes(f.accountId));
  }

  /** Where the picked conversations can go: their account's folders, but not where they are.
   * For Gmail its labels, which they can have several of, and Inbox and Done after those. */
  get moveChoices(): MailFolder[] {
    const account = this.moveTargets[0]?.accountId;
    // A pinned conversation (from Recent Opens) isn't in the list behind it.
    const here = this.search === null && !this.pinned ? this.mailbox : null;
    const all = this.folders.filter(
      (f) =>
        f.accountId === account &&
        !(f.role === "inbox" && here === "inbox") &&
        !(f.role === "archive" && here === "done") &&
        !(here === "folder" && !f.label && f.id === this.folderId),
    );
    return this.labelling ? [...all.filter((f) => f.label), ...all.filter((f) => !f.label)] : all;
  }

  /** The conversations picked are in Gmail, so `l` is about labels. */
  get labelling(): boolean {
    const account = this.moveTargets[0]?.accountId;
    return account !== undefined && this.accountOf(account)?.provider === "google";
  }

  /** g l: picks a folder or label to open. */
  pickFolder() {
    this.overlay = "folders";
  }

  async openFolder(f: MailFolder) {
    this.overlay = null;
    await this.goTo(f.label ? "label" : "folder", f.id);
  }

  /** l: picks a folder to move the selection, or the current conversation, to; for Gmail, a label. */
  startMove() {
    const targets = this.batching ? this.batch : this.current ? [this.current] : [];
    if (!targets.length) return;
    if (targets.length === 1 && targets[0].draftId !== undefined) return this.showToast({ text: "That's a draft: Enter opens it, # discards it" });
    // A folder belongs to one account.
    if (targets.some((t) => t.accountId !== targets[0].accountId)) return this.showToast({ text: "Select conversations from one account to move or label them" });
    this.moveTargets = targets;
    this.overlay = "move";
  }

  async moveTo(f: MailFolder) {
    const picked = this.#takePicked();
    if (!picked) return;
    const { targets, place, from, wasCurrent } = picked;
    try {
      const out = await api.moveThreads(targets.map(ref), f.id, from);
      this.clearChecked();
      this.showToast(out.label ? { text: out.label, undo: true } : { text: `Nothing to move to ${folderLabel(f)}. Mail you sent stays in Sent.` });
      if (!out.changed) return;
      await this.refresh();
      if (wasCurrent) await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** How many of the conversations picked have each label: [label, how many]. */
  labelsPicked(): Promise<[number, number][]> {
    return api.labelsOn(this.moveTargets.map(ref), this.#openedFrom);
  }

  /** Puts a label on the picked conversations, or takes it off. `archive`: a move, out of the inbox. */
  async labelPicked(l: MailFolder, on: boolean, archive = false) {
    const picked = this.#takePicked();
    if (picked) await this.#label(picked, l.id, on, archive);
  }

  /** Makes a label in Gmail and puts it on the picked conversations. */
  async labelNew(name: string, archive = false) {
    const picked = this.#takePicked();
    if (!picked) return;
    try {
      const id = await api.createLabel(picked.targets[0].accountId, name);
      await this.refreshFolders();
      await this.#label(picked, id, true, archive);
    } catch (e) {
      this.showToast({ text: `Couldn't make the label ${name}: ${e}`, error: true });
    }
  }

  /** Closes the picker and gives what it was for, and where that was: making a label takes a
   * moment, in which you can go elsewhere. */
  #takePicked(): Picked | null {
    const targets = this.moveTargets;
    if (this.overlay === "move") this.overlay = null;
    this.moveTargets = [];
    const cur = this.current;
    const place = this.#place();
    return targets.length ? { targets, place, from: this.#openedFrom, wasCurrent: !!cur && targets.some((t) => same(t, cur)), wasListed: this.#indexOf(place.current) >= 0 } : null;
  }

  async #label({ targets, place, from, wasCurrent, wasListed }: Picked, id: number, on: boolean, archive: boolean) {
    try {
      const out = await api.labelThreads(targets.map(ref), id, on, archive, from);
      // A selection stays for the next label, as it does for u and s, unless it has left.
      if (archive) {
        const gone = new Set(targets.map(selection.keyOf));
        this.checked = new Set([...this.checked].filter((k) => !gone.has(k)));
      }
      this.showToast(out.label ? { text: out.label, undo: true } : { text: "Nothing to change" });
      if (!out.changed) return;
      await this.refresh();
      // Taken off in the label's own view, it has left that too. One from Recent Opens wasn't in
      // the list to begin with.
      if (wasCurrent && (archive || (!place.pinned && wasListed && this.#indexOf(place.current) < 0))) await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  // ---------- mailing lists ----------

  #received = (m: MessageRow) => m.folderRole !== "sentitems" && !this.isMe(m.fromAddress);

  /** The mailing list a conversation's newest received message came from, if it's from one. */
  async #findList(accountId: number, thread: MessageRow[]): Promise<MailingList | null> {
    const m = thread.findLast(this.#received);
    if (!m) return null;
    const way = await api.unsubscribeWay(accountId, m.id);
    return way && { messageId: m.id, accountId, name: senderName(m.fromName, m.fromAddress), way };
  }

  /** Looks whether the conversation just opened is from a mailing list, for its Unsubscribe link. */
  async #loadList() {
    const { thread, threadFor } = this;
    const accountId = this.current?.accountId;
    const last = thread.at(-1);
    if (this.list && !thread.some((m) => m.id === this.list!.messageId)) this.list = null;
    // Answered: a discussion, not something to leave at a glance (U still can).
    if (accountId === undefined || !last || !this.#received(last)) return;
    try {
      // The headers come with the body: wait for it rather than ask for them on their own.
      await getBody(last.id).catch(() => {});
      const list = await this.#findList(accountId, thread);
      if (this.threadFor === threadFor && this.current?.accountId === accountId) this.list = list;
    } catch {
      // Offline: no link; U says why.
    }
  }

  /** U: asks about leaving the mailing list the current conversation is from. */
  async startUnsubscribe() {
    const t = this.current;
    if (!t || t.draftId !== undefined) return;
    try {
      const thread = await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
      const list = await this.#findList(t.accountId, thread);
      // Moved on, or opened something else, while it was looked up.
      if (!same(this.current, t) || this.overlay !== null) return;
      if (!list) return this.showToast({ text: "This isn't from a mailing list you can unsubscribe from" });
      this.leaving = list;
      this.overlay = "unsubscribe";
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** Leaves the list the dialog asked about. */
  async unsubscribe() {
    const list = this.leaving;
    if (!list) return;
    if (this.overlay === "unsubscribe") this.overlay = null;
    this.leaving = null;
    try {
      if (list.way.kind === "page") return await api.openExternal(list.way.url);
      if (list.way.kind === "mail") {
        const { to, subject, body } = unsubscribeMail(list.way.url);
        const out = await api.sendMessage({ accountId: list.accountId, kind: "new", referenceMessageId: null, to: [to], cc: [], bcc: [], subject, body, html: textToHtml(body), attachments: [], droppedAttachments: [], draftId: null, conversationId: null });
        return this.#sendQueued(out, `Asking ${list.name} to take you off the list…`);
      }
      this.showToast({ text: `Unsubscribing from ${list.name}…` });
      if (await api.unsubscribeOneClick(list.accountId, list.messageId)) return this.showToast({ text: `Unsubscribed from ${list.name}. It can take a few days to stop.` });
      await api.openExternal(list.way.url);
      this.showToast({ text: `${list.name} didn't accept that, so its page is open in your browser`, error: true });
    } catch (e) {
      this.showToast({ text: `Couldn't unsubscribe: ${e}`, error: true });
    }
  }

  // ---------- snooze ----------

  /** Opens the snooze picker for `t` (default: the selection, else the current conversation). */
  startSnooze(t: ThreadRow | null = null) {
    const targets = t ? [t] : this.batching ? this.batch : this.current ? [this.current] : [];
    if (!targets.length) return;
    if (targets.length === 1 && targets[0].draftId !== undefined) return this.showToast({ text: "That's a draft: Enter opens it, # discards it" });
    this.snoozeTargets = targets;
    this.overlay = "snooze";
  }

  async snooze(until: Date) {
    const targets = this.snoozeTargets;
    if (!targets.length) return;
    const cur = this.current;
    const wasCurrent = !!cur && targets.some((t) => t.conversationId === cur.conversationId && t.accountId === cur.accountId);
    const place = this.#place();
    // Close at once, so keys typed straight after (g h, j) aren't swallowed by the dialog.
    if (this.overlay === "snooze") this.overlay = null;
    this.snoozeTargets = [];
    try {
      const batch = targets.length > 1;
      const inSnoozed = this.#special === "snoozed" && !this.pinned;
      const out = batch
        ? await api.snoozeThreads(targets.map(ref), until.toISOString(), this.#viewedFolder, inSnoozed)
        : await api.snoozeThread(targets[0].accountId, targets[0].conversationId, until.toISOString(), this.#viewedFolder, inSnoozed);
      if (batch) this.clearChecked();
      const what = out.changed > 1 ? ` ${out.changed} conversations` : "";
      if (out.label) this.showToast({ text: `Snoozed${what} until ${formatSendAt(until.toISOString())}`, undo: true });
      await this.refresh();
      this.refreshSnoozed();
      if (wasCurrent) await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  // ---------- "remind me if nobody replies" ----------

  /** The current conversation's reminder, while it's waiting for a reply. */
  reminder = $derived.by(() => {
    const t = this.current;
    return t ? this.snoozed.find((s) => s.ifNoReply && s.accountId === t.accountId && s.conversationId === t.conversationId) : undefined;
  });

  /** H: asks when to be reminded about the selection, else the current conversation. */
  startRemind() {
    const targets = this.batching ? this.batch : this.current ? [this.current] : [];
    if (!targets.length) return;
    if (targets.length === 1 && targets[0].draftId !== undefined) return this.showToast({ text: "That's a draft: open it and press Ctrl+Shift+H" });
    this.snoozeTargets = targets;
    this.overlay = "remind";
  }

  /** Whether any of the conversations the picker is for has a reminder to remove. */
  get remindersPicked(): boolean {
    return this.snoozeTargets.some((t) => this.snoozed.some((s) => s.ifNoReply && s.accountId === t.accountId && s.conversationId === t.conversationId));
  }

  /** Sets the reminder of the conversations the picker is for, or removes it (null). */
  async remind(until: Date | null, targets = this.snoozeTargets) {
    if (this.overlay === "remind") this.overlay = null;
    this.snoozeTargets = [];
    if (!targets.length) return;
    const cur = this.current;
    const listed = () => !!cur && this.threads.some((t) => t.accountId === cur.accountId && t.conversationId === cur.conversationId);
    const was = listed();
    const place = this.#place();
    try {
      const out = await api.remindThreads(targets.map(ref), until?.toISOString() ?? null);
      this.clearChecked();
      if (out.label) this.showToast({ text: until ? `You'll be reminded ${formatSendAt(until.toISOString())} if nobody replies` : out.label, undo: true });
      await Promise.all([this.refresh(), this.refreshSnoozed()]);
      // One that was here because nobody replied has gone again.
      if (was && !listed()) await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** Wakes snoozed conversations now (u in Snoozed): the selection, else the current one. */
  async unsnooze(t: ThreadRow | null = null) {
    const targets = t ? [t] : this.batching ? this.batch : this.current ? [this.current] : [];
    if (!targets.length) return;
    const place = this.#place();
    try {
      for (const x of targets) await api.unsnoozeThread(x.accountId, x.conversationId);
      this.clearChecked();
      this.showToast({ text: targets.length > 1 ? `${targets.length} conversations back in your inbox` : "Back in your inbox" });
      await this.refresh();
      this.refreshSnoozed();
      await this.#afterRemoval(place);
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  async refreshSnoozed() {
    try {
      this.snoozed = await api.listSnoozed();
    } catch {}
  }

  /** Mouse: run an action on a row without opening it (hover buttons). */
  async actAt(index: number, action: Action) {
    this.selected = index;
    await this.act(action);
  }

  /** Finds the newest invite in the loaded thread and fetches its event. */
  async #loadInvite() {
    const seq = ++this.#inviteSeq;
    // The newest actual request (invite or update); responses and cancellations don't get
    // RSVP buttons. Fall back to any meeting message if its kind isn't known yet.
    const newestFirst = [...this.thread].reverse();
    // Gmail doesn't mark invitations; the backend checks the newest received message's
    // text/calendar part (cached after the first look) and answers null for ordinary mail.
    const google = this.accountOf(this.current?.accountId ?? -1)?.provider === "google";
    const msg =
      newestFirst.find((m) => m.meetingMessageType === "meetingRequest") ??
      newestFirst.find((m) => m.messageType === "eventMessage" && !m.meetingMessageType) ??
      (google ? newestFirst.find((m) => m.folderRole !== "sentitems") : undefined);
    if (!msg) {
      this.invite = null;
      calendar.clearContext();
      return;
    }
    try {
      const invite = await api.inviteEvent(msg.id);
      if (seq !== this.#inviteSeq) return;
      this.#inviteFailed.delete(msg.id);
      this.invite = invite;
      // Show the meeting in the calendar sidebar, among everything else that day.
      // A series shows its next meeting: its own start can be months back.
      if (invite) calendar.showInContext(invite.next ?? invite.event);
      else calendar.clearContext();
    } catch (e) {
      if (seq === this.#inviteSeq) {
        this.invite = null;
        calendar.clearContext();
        // Gmail mail is only a guess until its calendar part is read: no toast for what may be ordinary mail.
        const knownInvite = !!msg.meetingMessageType || msg.messageType === "eventMessage";
        if (knownInvite && !this.#inviteFailed.has(msg.id)) this.showToast({ text: `Couldn't load the meeting details: ${e}`, error: true });
        this.#inviteFailed.add(msg.id);
      }
    }
  }

  async rsvp(response: Rsvp) {
    const inv = this.invite;
    if (!inv) return;
    const status = { accept: "accepted", tentative: "tentativelyAccepted", decline: "declined" }[response];
    // An invite fetch still in flight (e.g. from the refresh after opening) would bring
    // back the server's old answer; it must not overwrite this one.
    this.#inviteSeq++;
    try {
      await api.respondToEvent(inv.event.accountId, inv.event.remoteId, response);
      this.invite = { ...inv, event: { ...inv.event, response: status } };
      calendar.focus = this.invite.event;
      this.showToast({ text: { accept: "Accepted", tentative: "Tentatively accepted", decline: "Declined" }[response] });
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  async toggleRead() {
    if (this.batching) return this.triage(selection.readActionFor(this.batch));
    const t = this.current;
    if (t) await this.act(t.unreadCount > 0 ? "markRead" : "markUnread");
  }

  async toggleFlag() {
    if (this.batching) return this.triage(selection.flagActionFor(this.batch));
    const t = this.current;
    if (t) await this.act(t.isFlagged ? "unflag" : "flag");
  }

  async undo() {
    const s = this.#lastSend;
    // Newest first: what you've done since the send comes back before it does.
    if (s && Date.now() < s.until && !this.#sinceSend) {
      this.#lastSend = null;
      const ok = await this.unsend(s.id).catch(() => false);
      this.showToast(ok ? { text: "Send undone" } : { text: "Too late: it's already been sent", error: true });
      return;
    }
    try {
      const undone = await api.undo();
      if (this.#sinceSend) this.#sinceSend--;
      this.showToast({ text: undone ? undid(undone) : "Nothing to undo" });
      await Promise.all([this.refresh(), this.refreshRules()]);
      this.refreshSnoozed();
    } catch (e) {
      this.showToast({ text: String(e), error: true });
    }
  }

  /** Takes back something an agent did (Settings → Agents). Says whether any of it was. */
  async undoAgentStep(id: number): Promise<boolean> {
    try {
      const undone = await agentsApi.undo(id);
      this.showToast({ text: undone.undone ? undid(undone) : undone.already ? "That was undone before" : "Not undone: it has all been changed since" });
      return undone.undone > 0;
    } catch (e) {
      this.showToast({ text: String(e), error: true });
      return false;
    }
  }

  showToast(t: Toast) {
    if (t.undo) this.#sinceSend++;
    // A routine toast ("Created") mustn't wipe an error that has only just appeared.
    if (!t.error && this.toast?.error && Date.now() - this.#toastAt < 2000) return;
    this.toast = t;
    this.#toastAt = Date.now();
    clearTimeout(this.#toastTimer);
    this.#toastTimer = setTimeout(() => (this.toast = null), TOAST_MS);
  }

  // ---------- drafts ----------

  #queueDraftOp<T>(op: () => Promise<T>): Promise<T> {
    const run = this.#draftOps.then(op, op);
    this.#draftOps = run.catch(() => {});
    return run;
  }

  /** Saves a composer as a draft (or removes its draft once it's empty again). */
  #saveDraft(c: ComposerState): Promise<void> {
    return this.#queueDraftOp(async () => {
      if (this.#sending === c) return;
      if (!worthKeeping(c)) {
        // Its files are pictures taken out of the text: Ctrl+Z can bring them back while it's open.
        if (c.draftId !== null && !(await api.dropEmptyDraft(c.draftId, hadFiles(c)))) return;
        c.draftId = null;
        lastSaved.delete(c);
        return;
      }
      const doc = $state.snapshot(draftDoc(c)) as DraftDoc;
      const json = JSON.stringify([c.accountId, doc]);
      if (c.draftId !== null && lastSaved.get(c) === json) return; // nothing new
      c.draftId = await api.saveDraft(c.draftId, c.accountId, doc, hadFiles(c));
      lastSaved.set(c, json);
    })
      .then(() => this.refreshDrafts())
      .catch((e) => this.showToast({ text: `Couldn't save the draft: ${e}`, error: true }));
  }

  /** Saves the open composer as you type (the composer debounces). */
  autosave(c: ComposerState) {
    if (this.#composer === c) this.#saveDraft(c);
  }

  /** A composer closed or replaced: kept as a draft, or thrown away if it's empty. */
  #putAway(c: ComposerState, next: ComposerState | null, { quiet = false } = {}) {
    // Closed while its conversation shows: the draft stays a card there until you leave.
    if (!quiet && next === null && this.#shows(c)) {
      this.#dismissed = `${c.accountId}:${c.conversationId}`;
    }
    if (worthKeeping(c)) {
      this.#saveDraft(c);
      if (!quiet) this.showToast({ text: "Saved to Drafts" });
      return;
    }
    const kept = new Set(next?.attachments.map((f) => f.id));
    const drop = c.attachments.filter((f) => !kept.has(f.id)).map((f) => f.id);
    if (drop.length) api.removeDraftFiles(drop).catch(() => {});
    if (c.draftId !== null) this.#saveDraft(c); // empty now: removes the draft
  }

  /** Throws away the open composer: its draft and its files. */
  async discardComposer() {
    const c = this.#composer;
    if (!c) return;
    this.#discarding.add(c);
    this.#forgetDraft(c.draftId);
    this.#composer = null;
    await this.#queueDraftOp(async () => {
      if (c.draftId !== null) await api.deleteDraft(c.draftId);
      // Files added since the last save aren't in the draft yet.
      if (c.attachments.length) await api.removeDraftFiles(c.attachments.map((f) => f.id));
    }).catch(() => {});
    this.#discarding.delete(c);
    this.#forgetDraft(c.draftId); // its first save may have been on its way until now
    this.refreshDrafts();
    this.showToast({ text: "Draft discarded" });
  }

  /** Reopens a saved draft in the composer. */
  openDraft(d: SavedDraft) {
    if (this.#composer?.draftId === d.id) return;
    const c: ComposerState = { ...d.draft, remindAt: stillAhead(d.draft.remindAt), accountId: d.accountId, draftId: d.id };
    this.composer = c;
    lastSaved.set(this.composer!, JSON.stringify([c.accountId, draftDoc(c)]));
  }

  /** Discards a saved draft from the Drafts list. */
  async deleteDraft(id: number) {
    if (this.#composer?.draftId === id) return this.discardComposer();
    await this.#queueDraftOp(() => api.deleteDraft(id)).catch((e) => this.showToast({ text: String(e), error: true }));
    await this.refreshDrafts();
    this.showToast({ text: "Draft discarded" });
  }

  /** A draft that's on its way or thrown away: its conversation mustn't open it again from
   * the list as it was. A list asked for before now may still have it, and is ignored. */
  #forgetDraft(id: number | null) {
    this.#draftsAsked++;
    if (id !== null) this.drafts = this.drafts.filter((d) => d.id !== id);
  }

  #draftsAsked = 0;
  /** Composers being thrown away. One's first save may be on its way: the list can have its
   * draft before the composer knows it, until it's deleted. */
  #discarding = new Set<ComposerState>();

  async refreshDrafts() {
    const asked = ++this.#draftsAsked;
    let gone = false;
    try {
      const drafts = await api.listDrafts();
      if (asked !== this.#draftsAsked) return; // a newer list is on its way, or here
      const open = this.#composer;
      gone = this.drafts.some((d) => d.id === open?.draftId) && !drafts.some((d) => d.id === open?.draftId);
      this.drafts = drafts.filter((d) => ![...this.#discarding].some((c) => c.draftId === d.id));
    } catch {
      return;
    }
    if (gone) this.#closeGone();
    this.#takeFiles();
    this.#takeText();
    // The Inbox's draft rows follow, the selection staying where it was.
    if (this.#draftRowsHere || this.threads.some((t) => t.draftId !== undefined)) {
      const keep = this.current;
      this.threads = this.#mergeDrafts(this.threads, this.#exhausted);
      const idx = keep ? this.threads.findIndex((t) => t.accountId === keep.accountId && t.conversationId === keep.conversationId) : -1;
      this.selected = idx >= 0 ? idx : Math.min(this.selected, Math.max(0, this.threads.length - 1));
    }
  }

  /** A file attached to the open draft in Outlook or Gmail shows here too. (A save before that
   * keeps it: see `had` in `saveDraft`.) */
  #takeFiles() {
    const c = this.#composer;
    const last = c && lastSaved.get(c);
    const d = this.drafts.find((x) => x.id === c?.draftId && x.accountId === c.accountId);
    if (!c || !last || !d || this.#sending === c) return;
    const [account, doc] = JSON.parse(last) as [number, DraftDoc];
    const merged = mergeFiles(c.attachments, doc.attachments, d.draft.attachments);
    if (!merged) {
      // Shown already, but a save from before it came has just finished: it's known now, so taking
      // it out here counts.
      if (d.draft.attachments.some((f) => !doc.attachments.some((x) => x.id === f.id))) {
        lastSaved.set(c, JSON.stringify([account, { ...doc, attachments: d.draft.attachments }]));
      }
      return;
    }
    // Nothing of yours is left in it, and saving that would delete the draft: show what's there now.
    if (!worthKeeping({ ...c, attachments: merged.files })) {
      if (this.pendingFiles > 0) return; // but something is on its way into it
      this.#composer = { ...d.draft, remindAt: stillAhead(d.draft.remindAt), accountId: d.accountId, draftId: d.id };
      lastSaved.set(this.#composer!, JSON.stringify([d.accountId, draftDoc(this.#composer!)]));
      return;
    }
    const unchanged = JSON.stringify([c.accountId, $state.snapshot(draftDoc(c))]) === last;
    c.attachments = merged.files;
    // With nothing else to save this isn't an edit: what was written there meanwhile stays.
    lastSaved.set(c, JSON.stringify([account, { ...doc, attachments: unchanged ? merged.files : d.draft.attachments }]));
    if (merged.came.length) {
      const where = this.accountOf(c.accountId)?.provider === "google" ? "Gmail" : "Outlook";
      this.showToast({ text: `Attached in ${where}: ${merged.came.map((f) => f.name).join(", ")}` });
    }
  }

  /** The open composer, when you aren't writing in it and there's nothing of yours to save. */
  get #untouched(): ComposerState | null {
    const c = this.#composer;
    if (!c || this.#sending === c || this.composerActive || this.pendingFiles > 0) return null;
    return JSON.stringify([c.accountId, $state.snapshot(draftDoc(c))]) === lastSaved.get(c) ? c : null;
  }

  /** The open draft was discarded by an agent, or in Outlook or Gmail. It closes, or it would look
   * as if it's still there. With something of yours in it, it stays and is saved anew. */
  #closeGone() {
    const c = this.#composer;
    if (!c || this.#sending === c) return;
    if (this.#untouched) {
      this.#composer = null;
      return;
    }
    c.draftId = null;
    lastSaved.delete(c);
  }

  /** The open draft was changed by an agent, or in Outlook or Gmail. While it's untouched, it shows
   * as it is now. */
  #takeText() {
    const c = this.#untouched;
    const d = this.drafts.find((x) => x.id === c?.draftId && x.accountId === c.accountId);
    if (!c || !d) return;
    const now: ComposerState = { ...d.draft, remindAt: stillAhead(d.draft.remindAt), accountId: d.accountId, draftId: d.id, focus: false };
    const text = (x: ComposerState) => JSON.stringify([x.to, x.cc, x.bcc, x.subject, x.html]);
    if (text(now) === text(c)) return;
    this.#composer = now;
    lastSaved.set(this.#composer!, JSON.stringify([d.accountId, draftDoc(now)]));
  }

  #openDraftRow(id: number) {
    const d = this.drafts.find((x) => x.id === id);
    if (d) this.openDraft(d);
  }

  /** A draft that may have been written since the list was read. */
  async openSavedDraft(id: number) {
    await this.refreshDrafts();
    this.#openDraftRow(id);
  }

  // ---------- compose ----------

  compose(prefill: { to?: string; cc?: string; bcc?: string; subject?: string; body?: string; attachments?: DraftFile[] } = {}) {
    if (!this.account) return;
    this.composer = { accountId: this.account.id, kind: "new", referenceMessageId: null, conversationId: null, to: prefill.to ?? "", cc: prefill.cc ?? "", bcc: prefill.bcc ?? "", subject: prefill.subject ?? "", body: prefill.body ?? "", html: withSignature(textToHtml(prefill.body ?? ""), this.startingSignature(this.account.id, "new")), attachments: prefill.attachments ?? [], droppedAttachments: [], draftId: null };
  }

  /** An email link: a new message with what the link fills in, over whatever's open. */
  composeMailto(url: string) {
    this.overlay = null;
    calendar.selected = null;
    this.compose(parseMailto(url));
  }

  /** Reply, reply all or forward: the message you're on, else the conversation's newest. */
  async respond(kind: Exclude<DraftKind, "new">) {
    const t = this.current;
    // Reply from the account the conversation belongs to.
    const account = this.accountOf(t?.accountId ?? -1);
    if (!t || !account) return;
    if (t.draftId !== undefined) return this.#openDraftRow(t.draftId);
    // Already started one here: that's the reply to carry on with, like Superhuman.
    // Already writing one of these here (r and a share a reply; f a forward): carry on with
    // it, like Superhuman. Something else starts anew, keeping that one as a draft.
    const family = (k: DraftKind) => (k === "forward" ? "forward" : "reply");
    const focused = this.#shows(t) ? this.focusedMessage : undefined;
    // Nor is one to another message than the one you've gone to. One started in Outlook or
    // Gmail doesn't always say which it answers: then who it's to has to fit.
    const answers = (d: { to: string; referenceMessageId: number | null }, m: MessageRow) =>
      d.referenceMessageId === null ? !!m.fromAddress && d.to.toLowerCase().includes(m.fromAddress.toLowerCase()) : d.referenceMessageId === m.id;
    const carriesOn = (d: { kind: DraftKind; to: string; referenceMessageId: number | null }) => family(d.kind) === family(kind) && (!focused || answers(d, focused));
    const open = this.#composer;
    if (open && this.composerInline && carriesOn(open)) return this.focusComposer();
    const existing = this.drafts.find((d) => d.accountId === t.accountId && d.draft.conversationId === t.conversationId && carriesOn(d.draft));
    if (existing) return this.openDraft(existing);
    // In the list alone, what's loaded can be from before its newest reply came.
    const msgs = this.#onScreen && this.#shows(t) ? this.thread : await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
    const ref = focused ?? msgs.find((m) => m.answerThis);
    if (!ref) return;
    this.composer = {
      accountId: account.id,
      kind,
      referenceMessageId: ref.id,
      conversationId: t.conversationId,
      ...ref[kind],
      bcc: "",
      body: "",
      html: withSignature("", this.startingSignature(account.id, kind)),
      attachments: [],
      droppedAttachments: [],
      draftId: null,
    };
  }

  /** E: a meeting with the people of the message you're on, else of the conversation's newest from
   * someone else: who wrote it and who it's to, and those in Cc as optional. */
  async startMeeting() {
    const t = this.current;
    if (!t || t.draftId !== undefined) return;
    const msgs = this.#onScreen && this.#shows(t) ? this.thread : await api.getThread(t.accountId, t.conversationId, this.#openedFrom);
    if (!same(this.current, t) || this.overlay !== null) return; // you've gone on
    const isMe = (a: string | null) => this.isMe(a, t.accountId);
    const ref = (this.#shows(t) ? this.focusedMessage : undefined) ?? [...msgs].reverse().find((m) => !isMe(m.fromAddress)) ?? msgs.at(-1);
    if (!ref) return;
    calendar.editing = {
      mode: "create",
      // A shared mailbox has no calendar here: it's in yours.
      accountId: this.accountOf(t.accountId)?.sharedVia ?? t.accountId,
      meeting: { subject: bareSubject(ref.subject), guests: guestsOf(ref, isMe) },
    };
    this.overlay = "editevent";
  }

  /** Sends the composer's message after the undo delay, or at `sendAt` when scheduling. */
  async send(sendAt?: Date) {
    const c = this.composer;
    if (!c || this.#sending === c) return; // on its way already
    // Sent now, it would go without the file still on its way.
    if (this.pendingFiles > 0) return this.showToast({ text: "Still attaching: send again in a moment", error: true });
    if (c.remindAt && new Date(c.remindAt) <= (sendAt ?? new Date())) {
      return this.showToast({ text: "The reminder is set for before it's sent: change it (Ctrl+Shift+H) and send again", error: true });
    }
    const split = (s: string) => s.split(/[,;]/).map((x) => x.trim()).filter(Boolean);
    this.#sending = c;
    try {
      // A save still on its way would bring the draft back after the send removed it.
      await this.#draftOps;
      const out = await api.sendMessage({
        accountId: c.accountId,
        kind: c.kind,
        referenceMessageId: c.referenceMessageId,
        to: split(c.to),
        cc: split(c.cc),
        bcc: split(c.bcc),
        subject: c.subject,
        body: c.body,
        html: c.html,
        sendAt: sendAt?.toISOString(),
        attachments: going(c.attachments, c.html).map((f) => f.id),
        droppedAttachments: c.kind === "forward" ? c.droppedAttachments : [],
        draftId: c.draftId,
        had: hadFiles(c),
        conversationId: c.conversationId,
        remindAt: c.remindAt,
      });
      // Not the setter: the outbox has the files now, and the draft goes with the send. And
      // only this one: another composer may have opened while the send was on its way.
      this.#forgetDraft(c.draftId);
      if (this.#composer === c) this.#composer = null;
      // Answered: the next r is about the newest again.
      if (c.referenceMessageId === this.focusedId) this.focusedId = null;
      this.refreshDrafts();
      this.#sendQueued(out, out.scheduled ? `Scheduled for ${formatSendAt(out.sendAt)}` : "Sending…");
    } catch (e) {
      this.showToast({ text: String(e), error: true });
      this.refreshDrafts(); // it may be about a file attached elsewhere
    } finally {
      if (this.#sending === c) this.#sending = null;
    }
  }

  /** A message is on its way: says so, with Undo while it can be taken back. */
  #sendQueued(out: SendOutcome, text: string) {
    const delayMs = new Date(out.sendAt).getTime() - Date.now();
    // Undo works while the toast is up, and never after the message has gone.
    this.#lastSend = { id: out.id, until: Date.now() + (out.scheduled ? TOAST_MS : Math.max(0, delayMs)) };
    this.showToast({ text, undo: out.scheduled || delayMs > 0 });
    this.#sinceSend = 0;
    this.refreshScheduled();
  }

  /** You approved an agent's draft. */
  agentSent(out: SendOutcome, draft: number) {
    this.#forgetDraft(draft);
    this.refreshDrafts();
    this.#sendQueued(out, "Sending…");
  }

  /** Takes back a send that hasn't gone and reopens it in the composer. */
  async unsend(id: number): Promise<boolean> {
    const q = await api.cancelSend(id);
    this.refreshScheduled();
    if (!q) return false;
    const d = q.draft;
    this.composer = {
      accountId: q.accountId,
      kind: d.kind,
      referenceMessageId: d.referenceMessageId ?? null,
      // Back under its conversation if that's still the one showing.
      conversationId: this.thread.some((m) => m.id === d.referenceMessageId) ? this.threadFor : null,
      to: d.to.join(", "),
      cc: d.cc.join(", "),
      bcc: (d.bcc ?? []).join(", "),
      subject: d.subject,
      body: d.body,
      html: d.html || textToHtml(d.body),
      attachments: d.attachments ?? [],
      droppedAttachments: d.droppedAttachments ?? [],
      remindAt: stillAhead(d.remindAt),
      // Back on its draft (out of Drafts while it was being sent).
      draftId: d.draftId ?? null,
    };
    lastSaved.set(this.composer!, JSON.stringify([q.accountId, draftDoc(this.composer!)]));
    this.refreshDrafts();
    return true;
  }

  /** Cancels a scheduled message without reopening it. */
  async cancelScheduled(id: number) {
    const q = await api.cancelSend(id);
    this.refreshScheduled();
    this.showToast(q ? { text: "Scheduled message cancelled" } : { text: "That message has already been sent", error: true });
  }

  async refreshScheduled() {
    try {
      this.scheduled = await api.scheduledSends();
    } catch {}
  }

  // ---------- misc ----------

  /**
   * Pull the bodies around the cursor into the in-memory cache so opening (or j/k in the
   * reader) skips even the IPC round trip. Rust's background prefetch has usually put them
   * in SQLite already; this covers older mail and anything it hasn't reached yet.
   */
  #schedulePrefetch() {
    clearTimeout(this.#prefetchTimer);
    this.#prefetchTimer = setTimeout(() => {
      const s = this.selected;
      for (const i of [s, s + 1, s + 2, s + 3, s - 1]) {
        const t = this.threads[i];
        if (t && t.draftId === undefined) prefetchBody(t.messageId);
      }
    }, PREFETCH_DELAY_MS);
  }

  async syncNow() {
    try {
      await api.syncNow();
    } catch (e) {
      this.error = String(e);
    }
  }
}

export const mail = new MailStore();

/** The same conversation, in the same mailbox. */
const same = (a: ThreadRow | null | undefined, b: { accountId: number; conversationId: string | null }) => !!a && a.accountId === b.accountId && a.conversationId === b.conversationId;
/** A split, whatever its place among them. */
const splitKey = (s: SplitInfo | undefined) => s && (s.builtin ? "inbox" : (s.id ?? s.query));

const ref = (t: ThreadRow) => ({ accountId: t.accountId, conversationId: t.conversationId });
