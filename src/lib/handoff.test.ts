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

const { handle } = await import("./handoff.svelte");

const conversation = { accountId: 1, conversationId: "c" } as Pending["open"];
const both: Pending = { shared: null, open: conversation, event: null, mailto: ["mailto:a@b.c"] };

describe("a notification and an email link that arrive together", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mail.overlay = null;
  });

  it("shows both", async () => {
    expect(await handle(both)).toBeNull();
    expect(mail.openRecent).toHaveBeenCalledWith(conversation);
    expect(mail.composeMailto).toHaveBeenCalledWith("mailto:a@b.c");
  });

  it("keeps the link for later when an event is opened for editing while the conversation loads", async () => {
    mail.openRecent.mockImplementationOnce(async () => void (mail.overlay = "editevent"));
    expect(await handle(both)).toEqual({ ...both, open: null });
    expect(mail.composeMailto).not.toHaveBeenCalled();
    expect(mail.overlay).toBe("editevent");
  });
});
