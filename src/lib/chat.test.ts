import { describe, expect, it } from "vitest";
import { dayLabel, filterChats, initials, matchPeople, mentionAt, mentionsIn, mergeChats, rows, toggleReaction, withNewest, withOlder, type Chat, type ChatMessage, type Person } from "./chat";

const at = (min: number) => new Date(Date.UTC(2026, 11, 1, 2, min)).toISOString();
const msg = (id: string, min: number, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  id, fromId: "sam", fromName: "Sam", mine: false, createdAt: at(min), edited: false, deleted: false, html: id, editText: null, event: null, mentionsMe: false, quotes: [], attachments: [], reactions: [], ...extra,
});
const chat = (id: string, min: number, extra: Partial<Chat> = {}): Chat => ({
  id, kind: "group", title: id, members: [], tenantId: null, preview: "", previewFrom: null, previewMine: false, lastAt: at(min), unread: false, webUrl: null, ...extra,
});
const person = (name: string, id: string | null = name): Person => ({ id, name, email: null, guest: false });
const ids = (m: { id: string }[]) => m.map((x) => x.id);

describe("mergeChats", () => {
  it("replaces known chats, keeps older pages and sorts by the last message", () => {
    const out = mergeChats([chat("a", 5), chat("b", 4), chat("old", 1)], [chat("b", 9, { unread: true })]);
    expect(ids(out)).toEqual(["b", "a", "old"]);
    expect(out[0].unread).toBe(true);
  });
  it("compares times, not strings (Graph's fractions vary in length)", () => {
    const out = mergeChats([], [chat("early", 0, { lastAt: "2026-12-01T10:00:00Z" }), chat("late", 0, { lastAt: "2026-12-01T10:00:00.5Z" })]);
    expect(ids(out)).toEqual(["late", "early"]);
  });
});

describe("loading messages", () => {
  it("lays the newest page over what's loaded and keeps the link to older ones", () => {
    const have = { messages: [msg("1", 1), msg("2", 2)], older: "older-link" };
    const out = withNewest(have, { items: [msg("3", 3), msg("2", 2, { html: "edited" })], next: "page-2" });
    expect(ids(out.messages)).toEqual(["1", "2", "3"]);
    expect(out.messages[1].html).toBe("edited");
    expect(out.older).toBe("older-link");
  });
  it("starts over when a whole page arrived since, rather than hide the gap", () => {
    const pending = msg("local-1", 0, { pending: { state: "sending", out: { text: "x", mentions: [], images: [], quote: null } } });
    const out = withNewest({ messages: [msg("1", 1), pending], older: null }, { items: [msg("60", 60), msg("61", 61)], next: "page-2" });
    expect(ids(out.messages)).toEqual(["60", "61", "local-1"]);
    expect(out.older).toBe("page-2");
  });
  it("puts older messages in front", () => {
    const out = withOlder({ messages: [msg("3", 3)], older: "l" }, { items: [msg("2", 2), msg("1", 1)], next: null });
    expect(ids(out.messages)).toEqual(["1", "2", "3"]);
    expect(out.older).toBeNull();
  });
});

describe("toggleReaction", () => {
  it("adds, joins, leaves and drops an empty one", () => {
    const added = toggleReaction([], "👍");
    expect(added).toEqual({ on: true, list: [{ emoji: "👍", names: ["You"], count: 1, mine: true }] });
    expect(toggleReaction(added.list, "👍")).toEqual({ on: false, list: [] });
    const theirs = [{ emoji: "👍", names: ["Sam"], count: 1, mine: false }];
    expect(toggleReaction(theirs, "👍").list[0]).toMatchObject({ count: 2, mine: true });
  });
});

describe("rows", () => {
  it("names a run once, and again after a gap, another person, an event or a new day", () => {
    const list = [msg("1", 0), msg("2", 1), msg("3", 10), msg("4", 11, { fromId: "me", fromName: "Me" }), msg("5", 12, { event: "Sam left" }), msg("6", 13), msg("7", 60 * 24 * 2)];
    const out = rows(list);
    expect(out.filter((r) => r.kind === "day")).toHaveLength(2);
    expect(out.flatMap((r) => (r.kind === "message" && !r.first ? [r.m.id] : []))).toEqual(["2"]);
  });
});

it("labels days from the reader's own today", () => {
  const now = new Date(2026, 11, 29, 9);
  expect(dayLabel(new Date(2026, 11, 29, 0, 5).toISOString(), now)).toBe("Today");
  expect(dayLabel(new Date(2026, 11, 28, 23, 55).toISOString(), now)).toBe("Yesterday");
  expect(dayLabel(new Date(2025, 5, 1).toISOString(), now)).toContain("2025");
});

describe("mentions", () => {
  it("finds the name being typed before the caret, spaces included, but not in an address", () => {
    expect(mentionAt("hi @pri", 7)).toEqual({ start: 3, query: "pri" });
    expect(mentionAt("@Sam Car", 8)).toEqual({ start: 0, query: "Sam Car" });
    expect(mentionAt("hi @pri there", 7)).toEqual({ start: 3, query: "pri" });
    expect(mentionAt("sam@contoso", 11)).toBeNull();
    expect(mentionAt("hello", 5)).toBeNull();
  });
  it("matches first and last names, and skips people Teams can't name", () => {
    const people = [person("Sam Carter"), person("Priya Nair"), person("Sam Ghost", null)];
    expect(matchPeople(people, "sam c").map((p) => p.name)).toEqual(["Sam Carter"]);
    expect(matchPeople(people, "nai").map((p) => p.name)).toEqual(["Priya Nair"]);
    expect(matchPeople(people, "")).toHaveLength(2);
  });
  it("sends only the ones still in the text, once each", () => {
    const sam = { id: "1", name: "Sam" };
    expect(mentionsIn("ping @Sam", [sam, sam, { id: "2", name: "Priya" }])).toEqual([sam]);
  });
});

it("makes initials and filters by title, name or address", () => {
  expect([initials("Sam Carter"), initials("Priya"), initials("Ann Lee (Guest)"), initials("")]).toEqual(["SC", "P", "AL", "?"]);
  const list = [chat("Launch", 1), chat("x", 2, { members: [{ ...person("Priya Nair"), email: "pn@fabrikam.io" }] })];
  expect(ids(filterChats(list, "laun"))).toEqual(["Launch"]);
  expect(ids(filterChats(list, "fabrikam"))).toEqual(["x"]);
  expect(filterChats(list, " ")).toHaveLength(2);
});
