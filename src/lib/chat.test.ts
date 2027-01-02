import { describe, expect, it } from "vitest";
import { dayLabel, filterChats, initials, matchPeople, mentionAt, mentionsIn, emptyDraft, isEmptyDraft, hitParts, latestFirst, pendingBubble, rows, toggleReaction, tone, type Chat, type ChatMessage, type Pending, type Person, olderCount } from "./chat";

const at = (min: number) => new Date(Date.UTC(2026, 11, 1, 2, min)).toISOString();
const msg = (id: string, min: number, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  id, fromId: "sam", fromName: "Sam", mine: false, createdAt: at(min), edited: false, deleted: false, html: id, editText: null, event: null, quotes: [], attachments: [], reactions: [], ...extra,
});
const chat = (id: string, min: number, extra: Partial<Chat> = {}): Chat => ({
  id, key: `teams:1/${id}`, accountId: "teams:1", kind: "group", title: id, members: [], tenantId: null, preview: "", previewFrom: null, previewMine: false, previewEvent: false, done: false, wakeAt: null, readAt: null, muted: false, lastAt: at(min), unread: false, webUrl: null, ...extra,
});
const person = (name: string, id: string | null = name): Person => ({ id, name, email: null, guest: false });
const ids = (m: { id: string }[]) => m.map((x) => x.id);

it("sorts chats by time, not by text (Graph's fractions vary in length)", () => {
  const list = [chat("early", 0, { lastAt: "2026-12-01T10:00:00Z" }), chat("late", 0, { lastAt: "2026-12-01T10:00:00.5Z" })];
  expect(ids(latestFirst(list))).toEqual(["late", "early"]);
});

it("puts a chat back from a snooze on top, but not one still snoozed", () => {
  const woke = { wakeAt: Date.parse(at(9)) };
  expect(ids(latestFirst([chat("a", 5), chat("b", 1, woke)]))).toEqual(["b", "a"]);
  expect(ids(latestFirst([chat("a", 5), chat("b", 1, { ...woke, done: true })]))).toEqual(["a", "b"]);
});

it("splits a search hit where it matched", () => {
  expect(hitParts("The \u0001café\u0002 quote")).toEqual([
    { text: "The ", hit: false },
    { text: "café", hit: true },
    { text: " quote", hit: false },
  ]);
  expect(hitParts("\u0001a\u0002\u0001b\u0002").map((p) => p.hit)).toEqual([true, true]);
});

it("shows a message in the outbox as mine, with its quote and what went wrong", () => {
  const quote = { messageId: "1", from: "Sam", preview: "Hi" };
  const p: Pending = { id: "local", chat: "teams:1/c", at: Date.parse(at(3)), state: "failed", error: "offline", out: { text: "x", mentions: [], images: [], quote } };
  expect(pendingBubble(p)).toMatchObject({ id: "local", mine: true, createdAt: at(3), quotes: [quote], pending: { state: "failed", error: "offline" } });
  expect(pendingBubble({ ...p, state: "queued", error: null }).pending!.state).toBe("sending");
});

it("a draft counts once it holds words, a picture or a quote", () => {
  expect(isEmptyDraft({ ...emptyDraft(), text: "  \n" })).toBe(true);
  expect(isEmptyDraft({ ...emptyDraft(), text: "a" })).toBe(false);
  expect(isEmptyDraft({ ...emptyDraft(), quote: { messageId: "1", from: "Sam", preview: "" } })).toBe(false);
  expect(isEmptyDraft({ ...emptyDraft(), images: [{ contentType: "image/png", data: "" }] })).toBe(false);
});

it("gives a person the same colour every time, and spreads people over all of them", () => {
  expect(tone("sam")).toBe(tone("sam"));
  const used = new Set(Array.from({ length: 200 }, (_, i) => tone(`5a000000-0000-4000-8000-${String(i).padStart(12, "0")}`)));
  expect([...used].sort()).toEqual([1, 2, 3, 4, 5, 6, 7, 8].map((n) => `var(--color-tone-${n})`));
});

describe("toggleReaction", () => {
  it("adds, joins, leaves and drops an empty one", () => {
    const added = toggleReaction([], "👍");
    expect(added).toEqual({ on: true, list: [{ emoji: "👍", names: ["You"], count: 1, mine: true }] });
    expect(toggleReaction(added.list, "👍")).toEqual({ on: false, list: [] });
    const theirs = [{ emoji: "👍", names: ["Sam"], count: 1, mine: false }];
    expect(toggleReaction(theirs, "👍").list[0]).toMatchObject({ count: 2, mine: true });
  });
  it("takes the place of my last one, where a person has only one", () => {
    const list = [{ emoji: "👍", names: ["Sam", "You"], count: 2, mine: true }, { emoji: "🎉", names: ["Kim"], count: 1, mine: false }];
    expect(toggleReaction(list, "🎉", true)).toMatchObject({ on: true, list: [{ emoji: "👍", count: 1, mine: false }, { emoji: "🎉", count: 2, mine: true }] });
    expect(toggleReaction(list, "👍", true)).toMatchObject({ on: false, list: [{ emoji: "👍", count: 1, mine: false }, { emoji: "🎉", count: 1 }] });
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

it("draws the line above the first thing somebody else said since, and names them again", () => {
  const list = [msg("1", 0), msg("2", 1), msg("3", 2, { mine: true, fromId: "me", fromName: "Me" }), msg("4", 3, { event: "Kim joined" }), msg("5", 4), msg("6", 5)];
  const shape = (readAt: number | null) => rows(list, readAt).flatMap((r) => (r.kind === "message" ? [r.m.id] : r.kind === "new" ? ["new"] : []));
  expect(shape(Date.parse(at(1)))).toEqual(["1", "2", "3", "4", "new", "5", "6"]);
  expect(shape(Date.parse(at(5)))).not.toContain("new");
  expect(shape(null)).not.toContain("new");
  const split = rows([msg("1", 0), msg("2", 1)], Date.parse(at(0))).at(-1)!;
  expect(split).toMatchObject({ kind: "message", first: true });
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

describe("olderCount", () => {
  it("says how many there are, and leaves out what there's none of", () => {
    expect(olderCount({ messages: 12345, pictures: 1 }, "en-AU")).toBe("12,345 messages and 1 picture");
    expect(olderCount({ messages: 1, pictures: 0 }, "en-AU")).toBe("1 message");
    expect(olderCount({ messages: 0, pictures: 20 }, "en-AU")).toBe("20 pictures");
  });
});
