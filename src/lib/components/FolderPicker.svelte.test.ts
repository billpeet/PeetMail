// @vitest-environment happy-dom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { MailFolder } from "../api";

const item = (id: number, name: string, over: Partial<MailFolder> = {}): MailFolder => ({ id, accountId: 1, name, parentPath: "", role: null, unread: 0, label: true, ...over });
const fake = vi.hoisted(() => ({
  labelling: true,
  choices: [] as unknown[],
  /** When the answer to "which have they" comes. */
  counted: null as null | Promise<[number, number][]>,
  did: [] as unknown[][],
}));
vi.mock("#lib/mail.svelte.js", () => ({
  mail: {
    overlay: "move",
    foldersName: "Labels",
    moveTargets: [{ subject: "One" }, { subject: "Two" }],
    accountOf: () => null,
    get labelling() { return fake.labelling; },
    get moveChoices() { return fake.choices; },
    get openChoices() { return fake.choices; },
    refreshFolders: async () => {},
    labelsPicked: () => fake.counted,
    labelPicked: (f: MailFolder, on: boolean, archive: boolean) => fake.did.push(["label", f.name, on, archive]),
    labelNew: (name: string, archive: boolean) => fake.did.push(["new", name, archive]),
    moveTo: (f: MailFolder) => fake.did.push(["move", f.name]),
    openFolder: (f: MailFolder) => fake.did.push(["open", f.name]),
  },
}));
import FolderPicker from "./FolderPicker.svelte";

let shown: Record<string, unknown> | null = null;
const all = (id: string) => [...document.querySelectorAll<HTMLElement>(`[data-testid=${id}]`)];
const rows = () => all("folder-item").map((e) => [e.querySelector("[data-testid=folder-name]")!.textContent, e.dataset.on]);
const settle = async () => { await new Promise((r) => setTimeout(r)); flushSync(); };
function type(text: string) {
  const input = all("folder-input")[0] as HTMLInputElement;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}
const key = (name: string, ctrlKey = false) => { all("folder-input")[0].dispatchEvent(new KeyboardEvent("keydown", { key: name, ctrlKey, bubbles: true })); flushSync(); };
function show(mode: "open" | "move" = "move") {
  shown = mount(FolderPicker, { target: document.body, props: { mode } });
  flushSync();
}

beforeEach(() => {
  Object.assign(fake, { labelling: true, choices: [item(1, "Acme"), item(2, "Bills"), item(3, "To do"), item(3, "Inbox", { label: undefined, role: "inbox" })], counted: Promise.resolve([[3, 2], [2, 1]]), did: [] });
});
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = null;
});

test("what the conversations have comes first, and Enter takes off only what they all have", async () => {
  show();
  await settle();
  expect(rows()).toEqual([["Bills", "some"], ["To do", "all"], ["Acme", "none"], ["Inbox", undefined]]);
  key("Enter");
  key("ArrowDown");
  key("Enter");
  key("ArrowDown");
  key("Enter", true);
  key("ArrowDown");
  key("Enter");
  await settle();
  expect(fake.did).toEqual([["label", "Bills", true, false], ["label", "To do", false, false], ["label", "Acme", true, true], ["move", "Inbox"]]);
});

test("Ctrl+Enter on a label they have archives them, and doesn't take it off", async () => {
  show();
  await settle();
  key("ArrowDown");
  key("Enter", true);
  await settle();
  expect(fake.did).toEqual([["label", "To do", true, true]]);
});

test("Enter before it's known what they have waits for that", async () => {
  let answer!: (n: [number, number][]) => void;
  fake.counted = new Promise((r) => (answer = r));
  show();
  type("to do");
  key("Enter");
  await settle();
  expect([rows(), fake.did]).toEqual([[], []]);
  answer([[3, 2]]);
  await settle();
  expect(fake.did).toEqual([["label", "To do", false, false]]);
});

test("the row under the cursor is the same one after the list changes", async () => {
  show();
  await settle();
  key("ArrowDown"); // To do
  type("");
  key("ArrowDown");
  const before = all("folder-item").find((e) => e.dataset.active === "true")!.textContent;
  fake.choices = [item(9, "Aardvark"), ...fake.choices];
  await settle();
  expect(all("folder-item").find((e) => e.dataset.active === "true")!.textContent).toBe(before);
});

test("a name that isn't there can be made, below what matches", async () => {
  show();
  await settle();
  type("bill");
  expect([rows().length, all("folder-new")[0].textContent!.trim()]).toEqual([1, "New label “bill”"]);
  key("ArrowDown");
  key("ArrowDown");
  key("Enter");
  await settle();
  expect(fake.did).toEqual([["new", "bill", false]]);
  type("bills");
  expect(all("folder-new")).toEqual([]);
});

test("nothing is made where labels aren't what's picked", async () => {
  fake.labelling = false;
  show();
  type("zzz");
  expect([all("folder-new"), all("folder-none")[0].textContent!.trim()]).toEqual([[], "No matching label"]);
  await unmount(shown!);
  show("open");
  type("acm");
  key("Enter");
  await settle();
  expect(fake.did).toEqual([["open", "Acme"]]);
});
