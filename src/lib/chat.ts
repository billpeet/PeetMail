// Chat: the shapes Rust sends (src-tauri/src/chat) and what the chat window does with them
// that needs no window. State lives in chat.svelte.ts.
import { invoke } from "@tauri-apps/api/core";

/** A chat service, and what people call it. */
export type Provider = "teams";
export const SERVICE: Record<Provider, string> = { teams: "Teams" };
/** An account at a service, as Rust names it: "teams:3". */
export type AccountId = `${Provider}:${number}`;
/** `name`: what the user knows it by, an address say. */
export type ChatAccount = { id: AccountId; provider: Provider; name: string; connected: boolean };
export type Person = { id: string | null; name: string; email: string | null; guest: boolean };
export type Chat = {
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
  attachments: { name: string; url: string | null }[];
  reactions: Reaction[];
  /** Only on a message being sent from here, which has no id at the service yet. */
  pending?: { state: "sending" | "failed"; out: Outgoing; error: string | null };
};
export type Mention = { id: string; name: string };
export type OutImage = { contentType: string; data: string };
export type Outgoing = { text: string; mentions: Mention[]; images: OutImage[]; quote: Quote | null };
/** What's typed in a chat, kept while you look at another, and on disk. */
export type Draft = { text: string; mentions: Mention[]; images: OutImage[]; quote: Quote | null };
export type Pending = { id: string; chatId: string; at: number; state: "queued" | "sending" | "failed"; error: string | null; out: Outgoing };
/** Part of a chat, oldest first, and whether there's more before it. */
export type Loaded = { messages: ChatMessage[]; more: boolean };
export type Start = { chats: Chat[]; drafts: Record<string, Draft>; outbox: Pending[] };
export type ChatListing = { chats: Chat[]; next: string | null };
/** How a send went (Rust's `chat-sent` event). */
export type Sent = { accountId: AccountId; chatId: string; id: string; message?: ChatMessage; error?: string };

/** Whether messages arrive by themselves (Rust's `chat-live-status` event). */
export type LiveStatus = { state: "off" | "connecting" | "live" | "problem" | "leaving"; detail: string | null };
/** Something arrived (`chat-live`): the chats as they are now, and those whose messages changed. */
export type LiveChange = { accountId: AccountId; chats: Chat[]; changed: string[] };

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
  create: (accountId: AccountId, people: Person[], topic: string | null) => invoke<Chat>("chat_create", { accountId, people, topic }),
  image: (accountId: AccountId, url: string) => invoke<string>("chat_image", { accountId, url }),
};

/** The reactions Teams puts first. */
export const REACTIONS = ["👍", "❤️", "😆", "😮", "😢", "😡"];

/** The two halves of the list. */
export type View = "inbox" | "done";

/** When a chat last wanted attention: its last message, or the end of a snooze. */
const stirred = (c: Chat) => Math.max(Date.parse(c.lastAt), c.done ? 0 : (c.wakeAt ?? 0));
export const latestFirst = (chats: Chat[]) => [...chats].sort((a, b) => stirred(b) - stirred(a));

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

/** One of my reactions put on or taken off, before the service has said so. */
export function toggleReaction(list: Reaction[], emoji: string): { list: Reaction[]; on: boolean } {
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
