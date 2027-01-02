// @vitest-environment happy-dom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Agents } from "../api";

const fake = vi.hoisted(() => ({ agents: null as unknown, fails: false, steps: [] as unknown[], undone: [] as number[] }));
vi.mock("#lib/api.js", async (original) => {
  const change = (how: (a: Agents) => void) => async () => {
    if (fake.fails) throw "The database is busy";
    how(fake.agents as Agents);
    return structuredClone(fake.agents);
  };
  return {
    ...(await original<typeof import("../api")>()),
    onAgentStep: async () => () => {},
    agentsApi: {
      status: async () => structuredClone(fake.agents),
      set: (on: boolean) => change((a) => (a.on = on))(),
      change: (on: boolean) => change((a) => (a.changes = on))(),
      steps: async (most: number) => structuredClone({ steps: fake.steps.slice(0, most), more: fake.steps.length > most }),
      tick: (id: string, on: boolean) => change((a) => (a.accounts.find((b) => b.id === id)!.ticked = on))(),
    },
  };
});
vi.mock("#lib/mail.svelte.js", () => ({
  mail: {
    undoAgentStep: async (id: number) => {
      fake.undone.push(id);
      for (const s of fake.steps as { id: number; undone: boolean }[]) if (s.id === id) s.undone = true;
      return true;
    },
  },
}));

import AgentsSection from "./AgentsSection.svelte";

const account = { id: "mail:1", kind: "mail", name: "ana@x.com", shared: false, ticked: true, connected: true };
const program = { state: "ready", path: "/x/peetmail-cli", data: null as string | null, onPath: true, problem: null };
const box = (id: string) => document.querySelector<HTMLInputElement>(`[data-testid=${id}]`)!;
const text = () => document.body.textContent!.replace(/\s+/g, " ");

let shown: Record<string, unknown> | null = null;
async function show(over: object = {}) {
  fake.agents = { on: true, changes: false, accounts: [{ ...account }], program, problem: null, ...over };
  shown = mount(AgentsSection, { target: document.body });
  await vi.waitFor(() => expect(box("agents-on")).toBeTruthy());
}
async function click(id: string) {
  box(id).click();
  flushSync();
  await vi.waitFor(() => expect(box("agents-on").disabled).toBe(false));
  flushSync();
}
beforeEach(() => void Object.assign(fake, { fails: false, steps: [], undone: [] }));
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = null;
});

test("a box that couldn't be changed shows what still counts", async () => {
  await show();
  fake.fails = true;
  await click("agents-account");
  expect(text()).toContain("The database is busy");
  expect(box("agents-account").checked).toBe(true);
  await click("agents-on");
  expect(box("agents-on").checked).toBe(true);

  fake.fails = false;
  await click("agents-account");
  expect(box("agents-account").checked).toBe(false);
  await click("agents-on");
  expect(box("agents-on").checked).toBe(false);
  fake.fails = true;
  await click("agents-on");
  expect(box("agents-on").checked).toBe(false);
});

test("sorting mail is turned on by itself, and only while agents are let in", async () => {
  await show();
  expect(box("agents-changes").checked).toBe(false);
  await click("agents-changes");
  expect(box("agents-changes").checked).toBe(true);
  fake.fails = true;
  await click("agents-changes");
  expect(box("agents-changes").checked).toBe(true);
  fake.fails = false;
  await click("agents-on");
  expect(box("agents-changes")).toBeNull();
});

test("what agents changed can be undone here, also once they're shut out", async () => {
  const step = { id: 7, at: new Date().toISOString(), label: "Archived 5 conversations", subjects: ["Lunch", "", "Invoice"], things: 5, undone: false, kept: 0 };
  fake.steps = [step, { ...step, id: 6, label: "Flagged", subjects: ["Plan"], things: 1, undone: true, kept: 1 }];
  await show({ on: false, program: null });
  await vi.waitFor(() => expect(box("agents-steps")).toBeTruthy());
  expect(text()).toContain("Lunch, (no subject), Invoice and 2 more");
  expect(text()).toContain("1 had changed since and stayed as it was");
  expect(document.querySelectorAll("[data-testid=agents-step-undo]").length).toBe(1);
  box("agents-step-undo").click();
  await vi.waitFor(() => expect(document.querySelectorAll("[data-testid=agents-step-undone]").length).toBe(2));
  expect(fake.undone).toEqual([7]);
});

test("all of what agents changed can be got at", async () => {
  fake.steps = Array.from({ length: 60 }, (_, i) => ({ id: 60 - i, at: new Date().toISOString(), label: "Flagged", subjects: ["Plan"], things: 1, undone: false, kept: 0 }));
  await show();
  const count = () => document.querySelectorAll("[data-testid=agents-step-undo]").length;
  await vi.waitFor(() => expect(count()).toBe(50));
  await click("agents-steps-older");
  await vi.waitFor(() => expect(count()).toBe(60));
  expect(box("agents-steps-older")).toBeNull();
});

test("it says what a tick covers, and when agents can't get in", async () => {
  await show({ accounts: [account, { ...account, id: "teams:1", kind: "teams", connected: false }], problem: "Agents can't reach PeetMail: no room" });
  expect(text()).toContain("Mail, drafts and contacts");
  expect(text()).toContain("Teams chats on this PC, from before it was disconnected");
  expect(text()).toContain("Agents can't reach PeetMail: no room");
});

test("the line to paste has the whole path where a terminal doesn't know the program", async () => {
  await show();
  expect(text()).toContain("Use peetmail-cli to work with my mail.");
  await unmount(shown!);
  await show({ program: { ...program, path: "D:\\Work;Apps\\peetmail-cli.exe", data: "D:\\dev", onPath: false } });
  expect(text()).toContain("Use the program at D:\\Work;Apps\\peetmail-cli.exe to work with my mail. Run it with `skill` first. Give it --data D:\\dev each time.");
});

test("another program in the way doesn't mean agents are shut out", async () => {
  await show({ program: { ...program, state: "inTheWay" } });
  expect(text()).toContain("Agents that have PeetMail's own program can still read what's ticked");
});
