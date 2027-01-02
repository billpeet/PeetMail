// @vitest-environment happy-dom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Agents } from "../api";

const fake = vi.hoisted(() => ({ agents: null as unknown, fails: false }));
vi.mock("#lib/api.js", async (original) => {
  const change = (how: (a: Agents) => void) => async () => {
    if (fake.fails) throw "The database is busy";
    how(fake.agents as Agents);
    return structuredClone(fake.agents);
  };
  return {
    ...(await original<typeof import("../api")>()),
    agentsApi: {
      status: async () => structuredClone(fake.agents),
      set: (on: boolean) => change((a) => (a.on = on))(),
      tick: (id: string, on: boolean) => change((a) => (a.accounts.find((b) => b.id === id)!.ticked = on))(),
    },
  };
});
vi.mock("#lib/mail.svelte.js", () => ({ mail: {} }));

import AgentsSection from "./AgentsSection.svelte";

const account = { id: "mail:1", kind: "mail", name: "ana@x.com", shared: false, ticked: true, connected: true };
const program = { state: "ready", path: "/x/peetmail-cli", data: null as string | null, onPath: true, problem: null };
const box = (id: string) => document.querySelector<HTMLInputElement>(`[data-testid=${id}]`)!;
const text = () => document.body.textContent!.replace(/\s+/g, " ");

let shown: Record<string, unknown> | null = null;
async function show(over: object = {}) {
  fake.agents = { on: true, accounts: [{ ...account }], program, problem: null, ...over };
  shown = mount(AgentsSection, { target: document.body });
  await vi.waitFor(() => expect(box("agents-on")).toBeTruthy());
}
async function click(id: string) {
  box(id).click();
  flushSync();
  await vi.waitFor(() => expect(box("agents-on").disabled).toBe(false));
  flushSync();
}
beforeEach(() => void (fake.fails = false));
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

test("it says what a tick covers, and when agents can't get in", async () => {
  await show({ accounts: [account, { ...account, id: "teams:1", kind: "teams", connected: false }], problem: "Agents can't reach PeetMail: no room" });
  expect(text()).toContain("Mail, drafts and contacts");
  expect(text()).toContain("Teams chats on this PC, from before it was disconnected");
  expect(text()).toContain("Agents can't reach PeetMail: no room");
});

test("the line to paste has the whole path where a terminal doesn't know the program", async () => {
  await show();
  expect(text()).toContain("Use peetmail-cli to read my mail.");
  await unmount(shown!);
  await show({ program: { ...program, path: "D:\\Work;Apps\\peetmail-cli.exe", data: "D:\\dev", onPath: false } });
  expect(text()).toContain("Use the program at D:\\Work;Apps\\peetmail-cli.exe to read my mail. Run it with --help first. Give it --data D:\\dev each time.");
});

test("another program in the way doesn't mean agents are shut out", async () => {
  await show({ program: { ...program, state: "inTheWay" } });
  expect(text()).toContain("Agents that have PeetMail's own program can still read what's ticked");
});
