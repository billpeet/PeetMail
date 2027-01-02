import { describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({ api: { updateStatus: vi.fn(), installUpdate: vi.fn() }, onUpdateStatus: () => Promise.resolve(() => {}) }));
vi.mock("./mail.svelte", () => ({ mail: {} }));

const { updateText, updates } = await import("./updates.svelte");
type Status = Parameters<typeof updateText>[0];

const status = (s: Partial<Status>): Status => ({
  seq: 1,
  state: "idle",
  channel: "stable",
  installedChannel: "stable",
  automatic: true,
  metered: false,
  restarted: false,
  downloaded: 0,
  total: null,
  currentVersion: "0.2.0",
  version: null,
  notes: null,
  message: null,
  lastCheck: null,
  ...s,
});

describe("updateText", () => {
  it("says what's happening at each step", () => {
    expect(updateText(status({ state: "disabled" }))).toBe("Updates aren't available in this build.");
    expect(updateText(status({ state: "disabled", message: "Use your package manager." }))).toBe("Use your package manager.");
    expect(updateText(status({ state: "downloading", version: "0.3.0" }))).toBe("Downloading 0.3.0…");
    expect(updateText(status({ state: "ready", version: "0.3.0" }))).toBe("0.3.0 is ready. Restart to update.");
    expect(updateText(status({ state: "upToDate" }))).toBe("Up to date.");
  });

  it("passes the error through", () => {
    expect(updateText(status({ state: "error", message: "signature mismatch" }))).toBe("Couldn't update: signature mismatch");
  });
});

describe("updates store", () => {
  it("keeps the newest status when an older one arrives late", () => {
    updates.apply(status({ seq: 5, state: "ready", version: "0.3.0" }));
    updates.apply(status({ seq: 3, state: "idle" }));
    expect(updates.status?.state).toBe("ready");
    updates.apply(status({ seq: 6, state: "upToDate" }));
    expect(updates.status?.state).toBe("upToDate");
  });
});

describe("desktop update progress", () => {
  it("handles downloads with or without a content length and the handoff", () => {
    expect(updateText(status({ state: "downloading", version: "1.0", downloaded: 5, total: 8 }))).toContain("62%");
    expect(updateText(status({ state: "downloading", downloaded: 1048576 }))).toContain("1.0 MB");
    expect(updateText(status({ state: "available", version: "1.0" }))).toContain("1.0 is available");
    expect(updateText(status({ state: "waiting" }))).toContain("mailbox data");
    expect(updateText(status({ state: "verifying" }))).toContain("Verifying");
    expect(updateText(status({ state: "installing" }))).toContain("Installing");
  });
});

it("restores the right account's conversation and scroll position only for an update restart", async () => {
  const { api } = await import("./api");
  const { mail } = await import("./mail.svelte");
  const session = new Map<string, string>();
  const reader = { scrollTop: 180 };
  vi.stubGlobal("document", { querySelector: (selector: string) => selector.includes("reader") ? reader : null });
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => session.get(k),
    setItem: (k: string, v: string) => session.set(k, v),
    removeItem: (k: string) => session.delete(k),
  });
  const row = { accountId: 2, conversationId: "shared" };
  Object.assign(mail, {
    account: { id: 1 }, search: null, current: row, view: "reader", mailbox: "sent", selected: 0,
    threads: [{ ...row, accountId: 1 }, row], goTo: vi.fn(), refresh: vi.fn(),
  });
  try {
    updates.apply(status({ seq: 10, state: "ready" }));
    await updates.install();
    expect(api.installUpdate).toHaveBeenCalledOnce();
    reader.scrollTop = 0;
    mail.view = "list";
    vi.mocked(api.updateStatus).mockResolvedValue(status({ seq: 11, restarted: true }));
    await updates.init(Promise.resolve());
    await vi.waitFor(() => expect(reader.scrollTop).toBe(180));
    expect(mail.goTo).toHaveBeenCalledWith("sent");
    expect(mail.selected).toBe(1);
    expect(mail.view).toBe("reader");
    expect(session.size).toBe(0);
    updates.apply(status({ seq: 12, state: "ready" }));
    await updates.install();
    vi.mocked(api.updateStatus).mockResolvedValue(status({ seq: 13, restarted: false }));
    await updates.init(Promise.resolve());
    expect(mail.goTo).toHaveBeenCalledOnce();
    expect(session.size).toBe(0);
  } finally {
    vi.unstubAllGlobals();
  }
});

it.each(["folder", "label"] as const)("restores an open %s, unless it's been deleted since", async (kind) => {
  const { api } = await import("./api");
  const { mail } = await import("./mail.svelte");
  const session = new Map<string, string>();
  vi.stubGlobal("document", { querySelector: () => null });
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => session.get(k),
    setItem: (k: string, v: string) => session.set(k, v),
    removeItem: (k: string) => session.delete(k),
  });
  try {
    let seq = kind === "label" ? 40 : 20;
    for (const still of [true, false]) {
      const goTo = vi.fn();
      const refreshFolders = vi.fn(() => Promise.resolve(void Object.assign(mail, { folders: [{ id: 7, label: still === (kind === "label") }] })));
      Object.assign(mail, { account: { id: 1 }, search: null, current: null, view: "list", mailbox: kind, folderId: 7, folders: [{ id: 7, label: kind === "label" }], selected: 0, threads: [], goTo, refreshFolders, loadMore: vi.fn() });
      updates.apply(status({ seq: ++seq, state: "ready" }));
      await updates.install();
      vi.mocked(api.updateStatus).mockResolvedValue(status({ seq: ++seq, restarted: true }));
      await updates.init(Promise.resolve());
      await vi.waitFor(() => expect(refreshFolders).toHaveBeenCalled());
      await new Promise((r) => setTimeout(r));
      expect(goTo.mock.calls).toEqual(still ? [[kind, 7]] : []);
    }
  } finally {
    vi.unstubAllGlobals();
  }
});
