// Chat: the shapes Rust sends (src-tauri/src/chat) and what the chat window does with them
// that needs no window. State lives in chat.svelte.ts.
import { invoke } from "@tauri-apps/api/core";

export type Provider = "teams" | "whatsapp" | "signal";
/** What differs between chat services, as far as the window goes. Rust has its own rules (chat/provider.rs). */
export type Service = {
  /** What people call it. */
  name: string;
  /** A message I deleted can be brought back. Without that, PeetMail asks first. */
  undoDelete: boolean;
  /** One reaction per person: another takes its place. */
  oneReaction: boolean;
  /** Groups can be started from here. */
  groups: boolean;
  /** The list of chats is always all of them: one that isn't in it is gone, or has another id. */
  whole: boolean;
  newChatHint: string;
  /** Why a message can't be edited, when it can't. */
  noEdit: string;
  /** Pictures that can be sent, and how much in one message (Rust has the same limit). */
  pictures: { types: string[]; named: string; maxMb: number };
  connecting: string;
  /** For services linked to the user's phone: what that means, what they risk, and where the
   * phone has it. `forget`: what becomes of messages deleted here. */
  phone?: { about: string; risk: string; steps: string[]; after: string; forget: string };
};
export const SERVICES: Record<Provider, Service> = {
  teams: {
    name: "Teams",
    undoDelete: true,
    oneReaction: false,
    groups: true,
    whole: false,
    newChatHint: "Name or address of someone in your organisation",
    noEdit: "This message has formatting or pictures PeetMail can't edit. Edit it in Teams.",
    pictures: { types: ["image/png", "image/jpeg", "image/gif"], named: "PNG, JPEG and GIF", maxMb: 3 },
    connecting: "Connecting to your sync server…",
  },
  whatsapp: {
    name: "WhatsApp",
    undoDelete: false,
    oneReaction: true,
    groups: false,
    whole: true,
    newChatHint: "Name, or number with country code (+61…)",
    noEdit: "PeetMail can change plain text that quotes nothing, and WhatsApp takes changes for 15 minutes.",
    pictures: { types: ["image/png", "image/jpeg", "image/gif", "image/webp"], named: "PNG, JPEG, GIF and WebP", maxMb: 16 },
    connecting: "Connecting to WhatsApp…",
    phone: {
      about: "PeetMail becomes a linked device of your phone, like WhatsApp Web. Your recent messages are copied to this PC, and new ones arrive as they're sent.",
      risk: "WhatsApp has no official way for other apps to do this, and its terms don't allow it. It could restrict or ban your number. That's rare with ordinary use, but it's a risk you take.",
      steps: ["Open WhatsApp on your phone.", "Go to **Settings → Linked devices** (on Android, it's in the ⋮ menu).", "Choose **Link a device** and point your phone at this code."],
      after: "Your phone may take a minute after you scan it.",
      forget: "WhatsApp doesn't send old ones again, unless you link this phone anew.",
    },
  },
  signal: {
    name: "Signal",
    undoDelete: false,
    oneReaction: true,
    groups: false,
    whole: true,
    newChatHint: "Name, or number with country code (+61…)",
    noEdit: "PeetMail can change plain text that quotes nothing, and Signal takes changes for 24 hours.",
    pictures: { types: ["image/png", "image/jpeg", "image/gif", "image/webp"], named: "PNG, JPEG, GIF and WebP", maxMb: 16 },
    connecting: "Connecting to Signal…",
    phone: {
      about: "PeetMail becomes a linked device of your phone, like Signal's own desktop app. Your phone can send your messages along, and new ones arrive as they're sent.",
      risk: "Signal has no official way for other apps to do this, and PeetMail isn't approved by it. We don't know of anyone who lost their account over it, but that's a risk you take, and it can stop working when Signal changes something. Your messages are kept on this PC unencrypted.",
      steps: ["Open Signal on your phone.", "Go to **Settings → Linked devices** and choose **Link a new device**.", "Point your phone at this code, and choose to transfer your messages if you want them here."],
      after: "A long history can take some minutes to arrive after you scan it.",
      forget: "Signal doesn't send old ones again, unless you link this phone anew.",
    },
  },
};
/** The chat bridge (docs/CHAT-BRIDGE.md), as Rust's `chat-bridge` event says it. `off`: no sync
 * server that does this, which `detail` is about; `none`: none has been added. `startedAt`:
 * milliseconds. */
export type ChatBridge = {
  state: "off" | "connecting" | "none" | "away" | "on" | "problem";
  detail: string | null;
  code: string | null;
  paired: boolean;
  unlockedBy: string | null;
  version: string | null;
  startedAt: number | null;
  fingerprint: string | null;
  /** New keys have been made that it hasn't heard of yet. */
  replacing: boolean;
};
export const bridgeApi = {
  status: () => invoke<ChatBridge>("chat_bridge"),
  /** Adds one, or makes a code to pair it again. */
  pair: (brokenInto = false) => invoke<string>("chat_bridge_pair", { brokenInto }),
  cancel: () => invoke<void>("chat_bridge_cancel"),
  /** Returns what's left for the user to do, if anything. */
  remove: () => invoke<string | null>("chat_bridge_remove"),
  /** New chat keys, after losing a PC. */
  replace: () => invoke<void>("chat_bridge_replace"),
  /** Has an account this PC is linked to itself go on through the bridge. False: that has to be
   * linked to the phone first. */
  use: (accountId: AccountId) => invoke<boolean>("chat_bridge_use", { accountId }),
  /** What this PC could add for the others, or is adding. `chat-bridge-older` says when it changes. */
  older: () => invoke<Older[]>("chat_bridge_older"),
  /** "stop" keeps what's been added so far. */
  olderDo: (accountId: AccountId, what: "add" | "stop" | "decline") => invoke<void>("chat_bridge_older_do", { accountId, what }),
};
/** Messages of an account that this PC has from before the bridge was linked, and that aren't on the
 * sync server for the others. `done`: it added what it had, and there can be more since. */
export type Older = {
  accountId: AccountId;
  name: string;
  messages: number;
  pictures: number;
  state: "offered" | "declined" | "adding" | "stopping" | "done";
  sent: number;
  total: number;
  trouble: string | null;
};
/** "12,345 messages and 1 picture" */
export function olderCount(o: Pick<Older, "messages" | "pictures">, locale?: string): string {
  const n = (count: number, what: string) => count && `${count.toLocaleString(locale)} ${what}${count === 1 ? "" : "s"}`;
  return [n(o.messages, "message"), n(o.pictures, "picture")].filter(Boolean).join(" and ");
}
/** Fewer than this aren't worth asking about in the chat window. Settings has them all the same. */
export const WORTH_ADDING = 20;
/** What there is to say of a bridge that's there. */
export function bridgeLine(b: ChatBridge, locale?: string): string {
  const started = b.startedAt && `started ${new Date(b.startedAt).toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" })}`;
  const said = [b.version && `Version ${b.version}`, started, b.unlockedBy && `unlocked by ${b.unlockedBy}`].filter(Boolean);
  return said.join(" · ");
}

/** An account at a service, as Rust names it: "teams:3". */
export type AccountId = `${Provider}:${number}`;
/** `name`: what the user knows it by, an address say. `connected`: there's something to show.
 * `unlinked`: connecting starts from scratch. `unread`: chats in the inbox with something new.
 * `bridged`: it comes through the chat bridge, for all the user's PCs; `bridgeable`: this PC is
 * linked itself, and could use it. */
export type ChatAccount = { id: AccountId; provider: Provider; name: string; connected: boolean; unlinked: boolean; unread: number; bridged?: boolean; bridgeable?: boolean };
export const providerOf = (id: AccountId) => id.slice(0, id.indexOf(":")) as Provider;
export const serviceOf = (id: AccountId): Service => SERVICES[providerOf(id)];
/** What a chat, its draft and its messages go by in the window: two accounts can be in the same
 * chat, and then it's there twice. */
export type ChatKey = `${AccountId}/${string}`;
export const keyOf = (accountId: AccountId, chatId: string): ChatKey => `${accountId}/${chatId}`;
export function fromKey(key: ChatKey): { accountId: AccountId; chatId: string } {
  const at = key.indexOf("/");
  return { accountId: key.slice(0, at) as AccountId, chatId: key.slice(at + 1) };
}
export type Person = { id: string | null; name: string; email: string | null; guest: boolean };
/** A chat as Rust sends it. */
export type AccountChat = {
  id: string;
  kind: "oneOnOne" | "group" | "meeting" | string;
  title: string;
  /** Everyone else in it. */
  members: Person[];
  tenantId: string | null;
  preview: string;
  previewFrom: string | null;
  previewMine: boolean;
  previewEvent: boolean;
  lastAt: string;
  unread: boolean;
  /** Put away until somebody writes in it (Rust works this out: store.rs). */
  done: boolean;
  /** Snoozed until then, or since then (milliseconds). */
  wakeAt: number | null;
  /** Read through this message (milliseconds). */
  readAt: number | null;
  /** No notifications, unless a message names me. */
  muted: boolean;
  webUrl: string | null;
};
/** A chat among those of every account. */
export type Chat = AccountChat & { key: ChatKey; accountId: AccountId };
export const ofAccount = (accountId: AccountId, chats: AccountChat[]): Chat[] => chats.map((c) => ({ ...c, accountId, key: keyOf(accountId, c.id) }));
export type Quote = { messageId: string; from: string; preview: string };
export type Reaction = { emoji: string; names: string[]; count: number; mine: boolean };
export type ChatMessage = {
  id: string;
  fromId: string | null;
  fromName: string;
  mine: boolean;
  createdAt: string;
  edited: boolean;
  deleted: boolean;
  /** Sanitized in Rust. Pictures are `<img data-hosted>` or `<img data-remote>`, without a src; `<at data-me>` is my name. */
  html: string;
  /** What the edit box starts with; null when editing here would lose something. */
  editText: string | null;
  /** Something that happened ("Sam added Priya") rather than something said. */
  event: string | null;
  quotes: Quote[];
  /** `kept`: the service has the file itself (`chatApi.file`); otherwise it's at `url`. */
  attachments: { name: string; url: string | null; kept: boolean }[];
  reactions: Reaction[];
  /** Only on a message being sent from here, which has no id at the service yet. */
  pending?: { state: "sending" | "failed"; out: Outgoing; error: string | null };
};
export type Mention = { id: string; name: string };
export type OutImage = { contentType: string; data: string };
export type Outgoing = { text: string; mentions: Mention[]; images: OutImage[]; quote: Quote | null };
/** What's typed in a chat, kept while you look at another, and on disk. */
export type Draft = { text: string; mentions: Mention[]; images: OutImage[]; quote: Quote | null };
export type AccountPending = { id: string; chatId: string; at: number; state: "queued" | "sending" | "failed"; error: string | null; out: Outgoing };
export type Pending = Omit<AccountPending, "chatId"> & { chat: ChatKey };
/** Part of a chat, oldest first, and whether there's more before it. */
export type Loaded = { messages: ChatMessage[]; more: boolean };
export type Start = { chats: AccountChat[]; drafts: Record<string, Draft>; outbox: AccountPending[] };
export type ChatListing = { chats: AccountChat[]; next: string | null };
/** How a send went (Rust's `chat-sent` event). */
export type Sent = { accountId: AccountId; chatId: string; id: string; message?: ChatMessage; error?: string };

/** One that waits to go and wasn't typed here: an agent's, that you approved (Rust's `chat-queued` event). */
export type Queued = { accountId: AccountId; pending: AccountPending };
/** An agent's message for you to finish here. */
export type Handed = { accountId: AccountId; chatId: string; text: string; quote: Quote | null };

/** Whether messages arrive by themselves (Rust's `chat-live-status` event). */
export type LiveStatus = { state: "off" | "connecting" | "live" | "problem" | "leaving"; detail: string | null };
/** How linking a phone goes (Rust's `chat-link` event). The code is one SVG path, `size` wide and high. */
export type LinkEvent = { id: number } & ({ state: "code"; size: number; path: string } | { state: "done"; accountId: AccountId } | { state: "failed"; error: string });
/** Something arrived (`chat-live`): the chats as they are now, and those whose messages changed. */
export type LiveChange = { accountId: AccountId; chats: AccountChat[]; changed: string[] };

/** A message found by its words. In `text` what matched is between U+0001 and U+0002. */
export type Hit = { chatId: string; id: string; at: string; fromName: string; mine: boolean; text: string };

/** `start`, `cached`, `search`, `live`, `done`, `snooze`, `mute` and `draft` are local; the rest talk to the service. */
export const chatApi = {
  open: () => invoke<void>("open_chat"),
  accounts: () => invoke<ChatAccount[]>("chat_accounts"),
  connect: (accountId: AccountId) => invoke<void>("chat_connect", { accountId }),
  start: (accountId: AccountId) => invoke<Start>("chat_start", { accountId }),
  refresh: (accountId: AccountId) => invoke<ChatListing>("chat_refresh", { accountId }),
  more: (accountId: AccountId, next: string) => invoke<ChatListing>("chat_list_more", { accountId, next }),
  live: (accountId: AccountId) => invoke<LiveStatus>("chat_live", { accountId }),
  /** `around`: far enough back to show that message. `from`: everything since that time. */
  cached: (accountId: AccountId, chatId: string, back: { around?: string; from?: string } = {}) => invoke<Loaded>("chat_cached", { accountId, chatId, ...back }),
  search: (accountId: AccountId, query: string) => invoke<Hit[]>("chat_search", { accountId, query }),
  sync: (accountId: AccountId, chatId: string, from: string | null) => invoke<Loaded>("chat_sync", { accountId, chatId, from }),
  older: (accountId: AccountId, chatId: string, before: { id: string; at: string }) => invoke<Loaded>("chat_older", { accountId, chatId, before }),
  send: (accountId: AccountId, chatId: string, id: string, message: Outgoing) => invoke<void>("chat_send", { accountId, chatId, id, message }),
  retry: (accountId: AccountId, id: string) => invoke<boolean>("chat_retry", { accountId, id }),
  discard: (accountId: AccountId, id: string) => invoke<void>("chat_discard", { accountId, id }),
  draft: (accountId: AccountId, chatId: string, draft: Draft | null) => invoke<void>("chat_draft", { accountId, chatId, draft }),
  edit: (accountId: AccountId, chatId: string, messageId: string, text: string) =>
    invoke<{ html: string; editText: string | null }>("chat_edit", { accountId, chatId, messageId, text }),
  delete: (accountId: AccountId, chatId: string, messageId: string, undo: boolean) => invoke<void>("chat_delete", { accountId, chatId, messageId, undo }),
  react: (accountId: AccountId, chatId: string, messageId: string, emoji: string, on: boolean) =>
    invoke<void>("chat_react", { accountId, chatId, messageId, emoji, on }),
  mark: (accountId: AccountId, chatId: string, unread: boolean) => invoke<void>("chat_mark", { accountId, chatId, unread }),
  done: (accountId: AccountId, chatId: string, done: boolean) => invoke<void>("chat_done", { accountId, chatId, done }),
  snooze: (accountId: AccountId, chatId: string, wakeAt: number) => invoke<void>("chat_snooze", { accountId, chatId, wakeAt }),
  mute: (accountId: AccountId, chatId: string, muted: boolean) => invoke<void>("chat_mute", { accountId, chatId, muted }),
  people: (accountId: AccountId, query: string) => invoke<Person[]>("chat_people", { accountId, query }),
  create: (accountId: AccountId, people: Person[], topic: string | null) => invoke<AccountChat>("chat_create", { accountId, people, topic }),
  image: (accountId: AccountId, url: string) => invoke<string>("chat_image", { accountId, url }),
  /** Fetches the nth file in a message and opens it. */
  file: (accountId: AccountId, chatId: string, messageId: string, n: number) => invoke<void>("chat_file", { accountId, chatId, messageId, n }),
  /** The account a notification was clicked for, once. */
  wanted: () => invoke<AccountId | null>("chat_wanted"),
  /** The messages you said you'd finish here, once. */
  handed: () => invoke<Handed[]>("chat_handed"),
  /** The services a phone can be linked for. */
  linkable: () => invoke<Provider[]>("chat_linkable"),
  /** Links a phone; `chat-link` events with the returned id say how it goes. */
  link: (provider: Provider) => invoke<number>("chat_link", { provider }),
  cancelLink: (id: number) => invoke<void>("chat_link_cancel", { id }),
  /** The id a chat goes by now: a hidden one can turn out to be a number's. */
  now: (accountId: AccountId, chatId: string) => invoke<string>("chat_now", { accountId, chatId }),
  /** `forget`: and deletes its messages from this PC. Returns what's left for the user to do, if anything. */
  unlink: (accountId: AccountId, forget: boolean) => invoke<string | null>("chat_unlink", { accountId, forget }),
};

/** Dots that tell accounts apart, by service first: the first Teams account is always the same colour. */
const DOTS: Record<Provider, string[]> = { teams: ["bg-tone-7", "bg-tone-8", "bg-tone-1"], whatsapp: ["bg-tone-5", "bg-tone-3", "bg-tone-2"], signal: ["bg-tone-6", "bg-tone-4", "bg-tone-2"] };
export function dotOf(accounts: ChatAccount[], id: AccountId): string {
  const a = accounts.find((x) => x.id === id);
  if (!a) return "bg-ink-500";
  const dots = DOTS[a.provider];
  return dots[accounts.filter((x) => x.provider === a.provider).indexOf(a) % dots.length];
}
/** What to call an account: its service, and which one when there are two of those. */
export function labelOf(accounts: ChatAccount[], id: AccountId): string {
  const a = accounts.find((x) => x.id === id);
  if (!a) return "";
  const { name } = SERVICES[a.provider];
  return accounts.filter((x) => x.provider === a.provider).length > 1 ? `${name} (${a.name})` : name;
}

/** The reactions Teams puts first; WhatsApp and Signal take any. */
export const REACTIONS = ["👍", "❤️", "😆", "😮", "😢", "😡"];

/** The two halves of the list. */
export type View = "inbox" | "done";

/** When a chat last wanted attention: its last message, or the end of a snooze. */
const stirred = (c: Chat) => Math.max(Date.parse(c.lastAt), c.done ? 0 : (c.wakeAt ?? 0));
/** At the same moment, always in the same order, whichever account was heard from last. */
export const latestFirst = (chats: Chat[]) => [...chats].sort((a, b) => stirred(b) - stirred(a) || a.accountId.localeCompare(b.accountId));

/** A hit's text in parts, those that matched marked. */
export function hitParts(text: string): { text: string; hit: boolean }[] {
  return text
    .split(/(\u0001[^\u0002]*\u0002)/)
    .filter(Boolean)
    .map((t) => (t[0] === "\u0001" ? { text: t.slice(1, -1), hit: true } : { text: t, hit: false }));
}

/** A message in the outbox, as a bubble. */
export function pendingBubble(p: Pending): ChatMessage {
  return {
    id: p.id,
    fromId: null,
    fromName: "You",
    mine: true,
    createdAt: new Date(p.at).toISOString(),
    edited: false,
    deleted: false,
    html: "",
    editText: null,
    event: null,
    quotes: p.out.quote ? [p.out.quote] : [],
    attachments: [],
    reactions: [],
    pending: { state: p.state === "failed" ? "failed" : "sending", out: p.out, error: p.error },
  };
}

export const emptyDraft = (): Draft => ({ text: "", mentions: [], images: [], quote: null });
export const isEmptyDraft = (d: Draft) => !d.text.trim() && !d.images.length && !d.quote;

const TONES = 8;
/** One of the avatar colours (`--color-tone-1`… in app.css), always the same for a person or chat. */
export function tone(key: string): string {
  let h = 0;
  for (let i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) >>> 0;
  return `var(--color-tone-${(h % TONES) + 1})`;
}

/** One of my reactions put on or taken off, before the service has said so. `one`: it takes the
 * place of the one I had. */
export function toggleReaction(list: Reaction[], emoji: string, one = false): { list: Reaction[]; on: boolean } {
  const other = one ? list.find((r) => r.mine && r.emoji !== emoji) : undefined;
  if (other) return toggleReaction(toggleReaction(list, other.emoji).list, emoji);
  const had = list.find((r) => r.emoji === emoji);
  if (!had) return { list: [...list, { emoji, names: ["You"], count: 1, mine: true }], on: true };
  const on = !had.mine;
  const count = had.count + (on ? 1 : -1);
  return { list: count ? list.map((r) => (r === had ? { ...r, count, mine: on } : r)) : list.filter((r) => r !== had), on };
}

export type Row = { kind: "day"; key: string; at: string } | { kind: "new"; key: "new" } | { kind: "message"; key: string; m: ChatMessage; first: boolean };

const GROUP_MS = 5 * 60_000;

/** Messages as rows: a line where the day changes, one above the first message from somebody
 * else after `readAt`, and a name only where a run of one person's messages starts. */
export function rows(messages: ChatMessage[], readAt: number | null = null): Row[] {
  const out: Row[] = [];
  let prev: ChatMessage | null = null;
  const fresh = readAt === null ? undefined : messages.find((m) => !m.mine && !m.event && Date.parse(m.createdAt) > readAt);
  for (const m of messages) {
    const newDay = !prev || new Date(prev.createdAt).toDateString() !== new Date(m.createdAt).toDateString();
    if (newDay) out.push({ kind: "day", key: `day-${m.id}`, at: m.createdAt });
    if (m === fresh) out.push({ kind: "new", key: "new" });
    const first = newDay || m === fresh || !!m.event || !!prev!.event || prev!.fromId !== m.fromId || prev!.fromName !== m.fromName || Date.parse(m.createdAt) - Date.parse(prev!.createdAt) > GROUP_MS;
    out.push({ kind: "message", key: m.id, m, first });
    prev = m;
  }
  return out;
}

/** "Today", "Yesterday", else the date. */
export function dayLabel(iso: string, now = new Date()): string {
  const d = new Date(iso);
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (d.toDateString() === now.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  return new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long", ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }) }).format(d);
}

/** The @name being typed just before the caret: where it starts and what's typed of it. */
export function mentionAt(text: string, caret: number): { start: number; query: string } | null {
  const m = /(?:^|[\s([])@([^@\n]{0,40})$/.exec(text.slice(0, caret));
  return m ? { start: caret - m[1].length - 1, query: m[1] } : null;
}

/** People whose first or any later name starts with what's typed. */
export function matchPeople(people: Person[], query: string): Person[] {
  const q = query.toLowerCase();
  return people.filter((p) => p.id && (p.name.toLowerCase().startsWith(q) || p.name.toLowerCase().split(/\s+/).some((w) => q !== "" && w.startsWith(q))));
}

/** The people picked with @ whose names are still in the text. */
export function mentionsIn(text: string, picked: Mention[]): Mention[] {
  const seen = new Set<string>();
  return picked.filter((m) => text.includes(`@${m.name}`) && !seen.has(m.id) && !!seen.add(m.id));
}

export function initials(name: string): string {
  const words = name.replace(/\(.*?\)/g, "").trim().split(/\s+/).filter(Boolean);
  return ((words[0]?.[0] ?? "?") + (words.length > 1 ? words[words.length - 1][0] : "")).toUpperCase();
}

/** Chats whose title or people match what's typed in the filter. */
export function filterChats(chats: Chat[], text: string): Chat[] {
  const q = text.trim().toLowerCase();
  if (!q) return chats;
  return chats.filter((c) => c.title.toLowerCase().includes(q) || c.members.some((m) => m.name.toLowerCase().includes(q) || m.email?.toLowerCase().includes(q)));
}
