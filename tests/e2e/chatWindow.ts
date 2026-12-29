// Driving the Teams chat window (chat.spec.ts, chat-live.spec.ts).
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { isChat, waitForKeyboard } from "../harness/app.ts";

export type Fixtures = Parameters<Parameters<typeof test>[2]>[0];
export type App = Fixtures["app"];
export type Fake = Fixtures["fake"];

export const chatPages = (app: App) => app.browser.contexts().flatMap((c) => c.pages()).filter(isChat);

/** Opens the chat window from the main one (key 3). */
export async function openWindow(app: App): Promise<Page> {
  await app.page.keyboard.press("3");
  await expect.poll(() => chatPages(app).length, { timeout: 20_000 }).toBe(1);
  const w = chatPages(app)[0];
  await w.setViewportSize({ width: 1000, height: 720 });
  await expect(w.getByTestId("chat")).toBeVisible({ timeout: 15_000 });
  await waitForKeyboard(w);
  return w;
}

/** Opens it and gives it access to the account's chats. */
export async function connected(app: App): Promise<Page> {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-button").click();
  await expect(w.getByTestId("chat-list")).toHaveAttribute("data-loaded", "true", { timeout: 15_000 });
  return w;
}

export async function closeWindow(w: Page, app: App) {
  await w.keyboard.press("Control+w").catch(() => {});
  await expect.poll(() => chatPages(app).length).toBe(0);
}

/** Graph stops answering (`only`: requests for these paths) until the returned function is called. */
export function hold(fake: Fake, only: RegExp | null = null): () => void {
  let go = () => {};
  fake.state.config.holdOnly = only;
  fake.state.config.hold = new Promise<void>((done) => (go = done));
  return () => {
    fake.state.config.hold = null;
    go();
  };
}

export const chatRow = (w: Page, id: string) => w.locator(`[data-testid=chat-row][data-chat-id="${id}"]`);
export const bubble = (w: Page, text: string) => w.getByTestId("chat-message").filter({ hasText: text });

export async function open(w: Page, id: string) {
  await chatRow(w, id).click();
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", id);
  await expect(w.getByTestId("chat-messages")).toHaveAttribute("data-loaded", "true");
}

export const chatRequests = (fake: Fake, since: number) => fake.requestsSince(since).filter((r) => /\/chats|\/users/.test(r.path));

/** Notifications the app would have shown (PEETMAIL_NOTIFY_LOG). */
export async function toasts(app: Pick<App, "dataDir">): Promise<{ title: string; body: string }[]> {
  const raw = await readFile(join(app.dataDir, "notifications.jsonl"), "utf8").catch(() => "");
  return raw.split("\n").filter(Boolean).map((l) => JSON.parse(l));
}
