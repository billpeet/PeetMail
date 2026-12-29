import { expect, it, vi } from "vitest";
import { chatApi, type LiveStatus } from "./chat";
import { chat } from "./chat.svelte.js";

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
