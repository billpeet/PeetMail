// @vitest-environment happy-dom
import { flushSync, mount, unmount } from "svelte";
import { expect, test, vi } from "vitest";

const listAttachments = vi.hoisted(() => vi.fn(async (id: number) => [{ id: `a${id}`, name: `plan ${id}.pdf`, contentType: "application/pdf", size: 10 }]));
vi.mock("#lib/api.js", async (original) => {
  const real = await original<typeof import("../api")>();
  return { ...real, api: { ...real.api, listAttachments } };
});

import Attachments from "./Attachments.svelte";

test("the buttons stay, with the focus, when the conversation is read again (as when it's marked read)", async () => {
  let message = $state.raw({ id: 1 });
  const shown = mount(Attachments, { target: document.body, props: { get messageId() { return message.id; } } });
  const button = () => document.querySelector<HTMLButtonElement>("[data-testid=attachment]");
  await vi.waitFor(() => expect(button()?.textContent).toContain("plan 1.pdf"));
  const before = button()!;
  before.focus();

  message = { id: 1 };
  flushSync();
  expect(button()).toBe(before);
  expect(document.activeElement).toBe(before);

  // Another message's are its own.
  message = { id: 2 };
  flushSync();
  await vi.waitFor(() => expect(button()?.textContent).toContain("plan 2.pdf"));
  await unmount(shown);
});
