import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Pending } from "./api";

const mail = vi.hoisted(() => ({
  boot: {},
  account: {},
  overlay: null as string | null,
  composer: null,
  showMail: vi.fn(),
  openRecent: vi.fn(),
  composeMailto: vi.fn(),
}));
vi.mock("./mail.svelte.js", () => ({ mail }));
vi.mock("./calendar.svelte.js", () => ({ calendar: {} }));
vi.mock("./android.svelte.js", () => ({}));
vi.mock("./api.js", () => ({ api: {} }));

const { arrive, showWaiting } = await import("./handoff.svelte");

const conversation = { accountId: 1, conversationId: "c" } as Pending["open"];
const click: Pending = { shared: null, open: conversation, event: null, mailto: [] };
const link = (url: string): Pending => ({ shared: null, open: null, event: null, mailto: [url] });
const composed = () => mail.composeMailto.mock.calls.flat();

describe("notifications and email links that arrive close together", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mail.overlay = null;
  });

  it("shows a conversation and a link that came with it", async () => {
    arrive({ ...click, mailto: ["mailto:a"] });
    await showWaiting();
    expect(mail.openRecent).toHaveBeenCalledWith(conversation);
    expect(composed()).toEqual(["mailto:a"]);
  });

  it("shows one that arrives while a conversation loads after what was there before", async () => {
    let loaded = () => {};
    mail.openRecent.mockImplementationOnce(() => new Promise<void>((r) => (loaded = r)));
    arrive({ ...click, mailto: ["mailto:older"] });
    const first = showWaiting();
    arrive(link("mailto:newer"));
    await showWaiting();
    expect(composed()).toEqual([]);
    loaded();
    await first;
    expect(composed()).toEqual(["mailto:older", "mailto:newer"]);
  });

  it("keeps the rest, in order, while an event opened meanwhile is being edited", async () => {
    mail.openRecent.mockImplementationOnce(async () => {
      mail.overlay = "editevent";
      arrive(link("mailto:newer"));
    });
    arrive({ ...click, mailto: ["mailto:older"] });
    await showWaiting();
    expect(composed()).toEqual([]);
    expect(mail.overlay).toBe("editevent");
    mail.overlay = null;
    await showWaiting();
    expect(composed()).toEqual(["mailto:older", "mailto:newer"]);
    expect(mail.openRecent).toHaveBeenCalledTimes(1);
  });
});
