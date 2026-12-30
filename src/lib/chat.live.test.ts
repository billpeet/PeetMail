import { expect, it, vi } from "vitest";
import { chatApi, type LiveStatus } from "./chat";
import { chat } from "./chat.svelte.js";

it("opens on the account last used, by the number older versions saved it as too", async () => {
  vi.spyOn(chatApi, "accounts").mockResolvedValue([1, 2].map((n) => ({ id: `teams:${n}` as const, provider: "teams" as const, name: `${n}@peetmail.test`, connected: false })));
  for (const saved of ["2", "teams:2"]) {
    vi.stubGlobal("localStorage", { getItem: () => saved });
    chat.accountId = null;
    await chat.init();
    expect(chat.accountId).toBe("teams:2");
  }
  vi.unstubAllGlobals();
  chat.accountId = null;
});

it("a live status asked for doesn't replace one announced since", async () => {
  let answer = (_: LiveStatus) => {};
  vi.spyOn(chatApi, "accounts").mockResolvedValue([{ id: "teams:1", provider: "teams", name: "boris@peetmail.test", connected: true }]);
  vi.spyOn(chatApi, "start").mockResolvedValue({ chats: [], drafts: {}, outbox: [] });
  vi.spyOn(chatApi, "refresh").mockResolvedValue({ chats: [], next: null });
  vi.spyOn(chatApi, "live").mockImplementation(() => new Promise((done) => (answer = done)));
  const begun = chat.init();
  await vi.waitFor(() => expect(chatApi.live).toHaveBeenCalled());

  chat.liveStatus({ accountId: "teams:1", state: "live", detail: null });
  answer({ state: "connecting", detail: null });
  await begun;
  expect(chat.live.state).toBe("live");
});
