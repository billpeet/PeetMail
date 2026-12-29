// Teams chat: the shapes Rust sends (src-tauri/src/chat) and what the chat window does with
// them that needs no window. State lives in chat.svelte.ts.
import { invoke } from "@tauri-apps/api/core";

export type ChatAccount = { id: number; email: string; connected: boolean };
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
  lastAt: string;
  unread: boolean;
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
  /** Sanitized in Rust. Pictures are `<img data-hosted>` or `<img data-remote>`, without a src. */
  html: string;
  /** What the edit box starts with; null when editing here would lose something. */
  editText: string | null;
  /** Something that happened ("Sam added Priya") rather than something said. */
  event: string | null;
  mentionsMe: boolean;
  quotes: Quote[];
  attachments: { name: string; url: string | null }[];
  reactions: Reaction[];
  /** Only on a message being sent from here, which has no id at Teams yet. */
  pending?: { state: "sending" | "failed"; out: Outgoing };
};
export type Mention = { id: string; name: string };
export type OutImage = { contentType: string; data: string };
export type Outgoing = { text: string; mentions: Mention[]; images: OutImage[]; quote: string | null };
export type Page<T> = { items: T[]; next: string | null };

export const chatApi = {
  open: () => invoke<void>("open_chat"),
  accounts: () => invoke<ChatAccount[]>("chat_accounts"),
  connect: (accountId: number) => invoke<void>("chat_connect", { accountId }),
  list: (accountId: number, next: string | null = null) => invoke<Page<Chat>>("chat_list", { accountId, next }),
  messages: (accountId: number, chatId: string, next: string | null = null) => invoke<Page<ChatMessage>>("chat_messages", { accountId, chatId, next }),
  send: (accountId: number, chatId: string, message: Outgoing) => invoke<ChatMessage>("chat_send", { accountId, chatId, message }),
  edit: (accountId: number, chatId: string, messageId: string, text: string) =>
    invoke<{ html: string; editText: string | null }>("chat_edit", { accountId, chatId, messageId, text }),
  delete: (accountId: number, chatId: string, messageId: string, undo: boolean) => invoke<void>("chat_delete", { accountId, chatId, messageId, undo }),
  react: (accountId: number, chatId: string, messageId: string, emoji: string, on: boolean) =>
    invoke<void>("chat_react", { accountId, chatId, messageId, emoji, on }),
  markRead: (accountId: number, chatId: string, tenantId: string | null) => invoke<void>("chat_mark_read", { accountId, chatId, tenantId }),
  people: (accountId: number, query: string) => invoke<Person[]>("chat_people", { accountId, query }),
  create: (accountId: number, people: Person[], topic: string | null) => invoke<Chat>("chat_create", { accountId, people, topic }),
  image: (accountId: number, url: string) => invoke<string>("chat_image", { accountId, url }),
};

/** The reactions Teams puts first. */
export const REACTIONS = ["👍", "❤️", "😆", "😮", "😢", "😡"];

/** Loaded chats with a fresh page laid over them, latest first. */
export function mergeChats(have: Chat[], fresh: Chat[]): Chat[] {
  const byId = new Map(have.map((c) => [c.id, c]));
  for (const c of fresh) byId.set(c.id, c);
  return [...byId.values()].sort((a, b) => Date.parse(b.lastAt) - Date.parse(a.lastAt));
}

/** What's loaded of one chat: oldest first, and the link to the page before it. */
export type Loaded = { messages: ChatMessage[]; older: string | null };

const byTime = (a: ChatMessage, b: ChatMessage) => Date.parse(a.createdAt) - Date.parse(b.createdAt);

function merge(have: ChatMessage[], fresh: ChatMessage[]): ChatMessage[] {
  const byId = new Map(have.map((m) => [m.id, m]));
  for (const m of fresh) byId.set(m.id, m);
  const all = [...byId.values()];
  // What's still being sent stays last, whatever the two clocks say.
  return [...all.filter((m) => !m.pending).sort(byTime), ...all.filter((m) => m.pending)];
}

/**
 * The newest page laid over what's loaded. When they don't meet (more than a page arrived
 * since), the old part goes: keeping it would hide the gap between them.
 */
export function withNewest(have: Loaded | undefined, page: Page<ChatMessage>): Loaded {
  if (!have) return { messages: merge([], page.items), older: page.next };
  const known = new Set(have.messages.map((m) => m.id));
  if (page.next && !page.items.some((m) => known.has(m.id))) {
    return { messages: merge(have.messages.filter((m) => m.pending), page.items), older: page.next };
  }
  return { messages: merge(have.messages, page.items), older: have.older };
}

/** The page before what's loaded, put in front of it. */
export function withOlder(have: Loaded, page: Page<ChatMessage>): Loaded {
  // What's loaded is newer than the page only for messages in both.
  return { messages: merge(page.items, have.messages), older: page.next };
}

/** One of my reactions put on or taken off, before Teams has said so. */
export function toggleReaction(list: Reaction[], emoji: string): { list: Reaction[]; on: boolean } {
  const had = list.find((r) => r.emoji === emoji);
  if (!had) return { list: [...list, { emoji, names: ["You"], count: 1, mine: true }], on: true };
  const on = !had.mine;
  const count = had.count + (on ? 1 : -1);
  return { list: count ? list.map((r) => (r === had ? { ...r, count, mine: on } : r)) : list.filter((r) => r !== had), on };
}

export type Row = { kind: "day"; key: string; at: string } | { kind: "message"; key: string; m: ChatMessage; first: boolean };

const GROUP_MS = 5 * 60_000;

/** Messages as rows: a line where the day changes, and a name only where a run of one person's messages starts. */
export function rows(messages: ChatMessage[]): Row[] {
  const out: Row[] = [];
  let prev: ChatMessage | null = null;
  for (const m of messages) {
    const newDay = !prev || new Date(prev.createdAt).toDateString() !== new Date(m.createdAt).toDateString();
    if (newDay) out.push({ kind: "day", key: `day-${m.id}`, at: m.createdAt });
    const first = newDay || !!m.event || !!prev!.event || prev!.fromId !== m.fromId || prev!.fromName !== m.fromName || Date.parse(m.createdAt) - Date.parse(prev!.createdAt) > GROUP_MS;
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
