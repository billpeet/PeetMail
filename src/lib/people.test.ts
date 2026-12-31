// Address suggestions against a core that answers when it's told to: what comes back late from
// a directory mustn't move, replace or reopen anything.
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Contact } from "./api";

const core = vi.hoisted(() => ({
  local: {} as Record<string, unknown[]>,
  asked: [] as { account: number; text: string; answer: (found: unknown[]) => void }[],
  access: { contacts: false, directory: false },
  connect: () => Promise.resolve({ contacts: true, directory: true }) as Promise<unknown>,
}));
vi.mock("./api", () => ({
  api: {
    suggestContacts: (text: string) => Promise.resolve(core.local[text] ?? []),
    searchPeople: (account: number, text: string) => new Promise((answer) => core.asked.push({ account, text, answer })),
    peopleAccess: () => Promise.resolve(core.access),
    connectPeople: () => core.connect(),
  },
}));
const { PeopleSearch, PAUSE_MS, pickedName, refusal } = await import("./people.svelte");

const person = (name: string, source: Contact["source"] = "mail"): Contact => ({ name, address: `${name.toLowerCase().replace(" ", ".")}@x.com`, source });
const names = (p: { list: Contact[] }) => p.list.map((c) => c.name);
const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms);

const store = new Map<string, string>();
beforeEach(() => {
  vi.useFakeTimers();
  store.clear();
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) });
  Object.assign(core, { local: {}, asked: [], access: { contacts: false, directory: false }, connect: () => Promise.resolve({ contacts: true, directory: true }) });
});

describe("PeopleSearch", () => {
  it("adds the directory's people below the ones from this PC, and leaves your place alone", async () => {
    core.local.sam = [person("Sam Carter"), person("Sam Wu")];
    const p = new PeopleSearch(() => 7);
    void p.search("sam");
    await tick();
    expect(names(p)).toEqual(["Sam Carter", "Sam Wu"]);
    p.move(1);
    await tick(PAUSE_MS);
    expect(core.asked).toMatchObject([{ account: 7, text: "sam" }]);
    core.asked[0].answer([person("Sam Carter", "directory"), person("Sam Ali", "directory")]);
    await tick();
    expect(names(p)).toEqual(["Sam Carter", "Sam Wu", "Sam Ali"]);
    expect(p.list[0].source).toBe("mail");
    expect(p.active).toBe(1);
  });

  it("asks once you pause, not for every letter, and keeps who still matches meanwhile", async () => {
    const p = new PeopleSearch(() => 1);
    for (const text of ["p", "pr", "pri"]) {
      void p.search(text);
      await tick(PAUSE_MS / 2);
    }
    expect(core.asked).toEqual([]);
    await tick(PAUSE_MS);
    expect(core.asked.map((a) => a.text)).toEqual(["pri"]);
    core.asked[0].answer([person("Priya Nair", "directory"), person("Prisca Lee", "directory")]);
    await tick();
    void p.search("priy");
    await tick();
    expect(names(p)).toEqual(["Priya Nair"]);
  });

  it("an answer for what you typed before is dropped", async () => {
    const p = new PeopleSearch(() => 1);
    void p.search("ann");
    await tick(PAUSE_MS);
    void p.search("bob");
    await tick(PAUSE_MS);
    core.asked[0].answer([person("Ann Lee", "directory")]);
    await tick();
    expect(names(p)).toEqual([]);
  });

  it("a late answer doesn't reopen a list you closed", async () => {
    const p = new PeopleSearch(() => 1);
    void p.search("ann");
    await tick(PAUSE_MS);
    p.close();
    core.asked[0].answer([person("Ann Lee", "directory")]);
    await tick();
    expect(p.open).toBe(false);
  });

  it("leaves out people who are in already", async () => {
    core.local.sam = [person("Sam Carter"), person("Sam Wu")];
    const p = new PeopleSearch(() => 1, () => ["Sam.Carter@x.com"]);
    void p.search("sam");
    await tick();
    expect(names(p)).toEqual(["Sam Wu"]);
  });

  /** Types `text`, which the directory finds nobody for. */
  async function nobody(p: InstanceType<typeof PeopleSearch>, text: string) {
    void p.search(text);
    await tick(PAUSE_MS);
    core.asked.at(-1)?.answer([]);
    await tick();
  }

  it("offers to look further only for a name nobody matches, until you say not now", async () => {
    const p = new PeopleSearch(() => 1);
    await nobody(p, "zed@x.com");
    expect(p.asking).toBe(false);
    core.local.sam = [person("Sam Carter")];
    await nobody(p, "sam");
    expect(p.asking).toBe(false);
    await nobody(p, "zed");
    expect(p.asking).toBe(true);
    p.decline();
    expect(p.open).toBe(false);
    await nobody(p, "zed");
    expect(p.asking).toBe(false);
    await nobody(new PeopleSearch(() => 2), "zed");
    core.access = { contacts: true, directory: false };
    const allowed = new PeopleSearch(() => 3);
    await nobody(allowed, "zed");
    expect(allowed.asking).toBe(false);
  });

  it("once allowed it looks again for what you typed, though the browser took the focus", async () => {
    const p = new PeopleSearch(() => 1);
    await nobody(p, "zed");
    let allow!: () => void;
    core.connect = () => new Promise<void>((r) => (allow = r));
    void p.connect();
    p.close(); // the field lost the focus
    expect(p.asking && p.connecting).toBe(true);
    core.local.zed = [person("Zed Zhou", "contacts")];
    allow();
    await tick();
    expect(names(p)).toEqual(["Zed Zhou"]);
    expect(p.asking).toBe(false);
  });

  it("says why it can't, and nothing when you cancelled", async () => {
    const p = new PeopleSearch(() => 1);
    await nobody(p, "zed");
    core.connect = () => Promise.reject("sign-in failed: AADSTS90094: admin consent");
    await p.connect();
    expect(p.error).toContain("admin to approve");
    expect(p.asking).toBe(true);
    expect(refusal("sign-in failed: cancelled")).toBeNull();
    expect(refusal("sign-in failed: access_denied: AADSTS65004: User declined to consent to access the app.")).toContain("didn't allow it");
    expect(refusal("sign-in failed: access_denied: ")).toContain("didn't allow it");
    // An address isn't an administrator.
    expect(refusal("You can't open admin@x.com.")).toBe("You can't open admin@x.com.");
  });

  it("remembers the name of someone picked from the directory", () => {
    new PeopleSearch(() => 1).pick(person("Dana Fox", "directory"));
    expect(pickedName("Dana.Fox@x.com")).toBe("Dana Fox");
    expect(pickedName("someone@else.com")).toBeNull();
  });
});
