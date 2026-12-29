// Pictures in the text: pasted into a message, in drafts from here and from Outlook, and as
// a signature's logo.
import { closed, test, expect, openSettings, showSettingsPage, selectedRow, selectWithKeys, row, snap, syncNow, waitForSyncIdle } from "./fixtures";
import type { Page } from "@playwright/test";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET, leaves, parseMime } from "../harness/fake-gmail.ts";

type Sent = Record<string, any>;
type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];
const sentOfKind = (fake: Fake, kind: string) => fake.state.sent.filter((s: Sent) => s.kind === kind);
const pictures = (page: Page) => page.getByTestId("compose-body").getByTestId("text-picture");
/** The content ids an HTML body shows. */
const shown = (html: string) => [...html.matchAll(/<img [^>]*src="cid:([^"]+)"/g)].map((m) => m[1]);

/** Pastes a drawn picture into the text, as a screenshot tool leaves it. */
async function pastePicture(page: Page, testid = "compose-body", width = 1200, height = 300) {
  await page.getByTestId(testid).last().evaluate(
    async (el, { width, height }) => {
      const canvas = new OffscreenCanvas(width, height);
      const ctx = canvas.getContext("2d")!;
      const sky = ctx.createLinearGradient(0, 0, width, 0);
      sky.addColorStop(0, "#5b8def");
      sky.addColorStop(1, "#e2557b");
      ctx.fillStyle = sky;
      ctx.fillRect(0, 0, width, height);
      const dt = new DataTransfer();
      dt.items.add(new File([await canvas.convertToBlob({ type: "image/png" })], "image.png", { type: "image/png" }));
      el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    },
    { width, height },
  );
}

async function startNew(page: Page, subject: string) {
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-subject").fill(subject);
  await page.getByTestId("compose-body").click();
}

const loaded = (page: Page) => expect.poll(() => pictures(page).first().evaluate((el: HTMLImageElement) => el.naturalWidth)).toBeGreaterThan(0);

test("a pasted picture goes in the text, where the cursor is, and is sent there", async ({ inbox: page, fake }, testInfo) => {
  await startNew(page, "Drawing");
  await page.keyboard.type("Before");
  await page.keyboard.press("Enter");
  await pastePicture(page);
  await expect(pictures(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await page.keyboard.type("After");
  await loaded(page);
  await expect(pictures(page)).toHaveAttribute("width", "640"); // all of it is sent; it shows at a sensible size
  await expect(page.getByTestId("compose-attachments")).toHaveCount(0);
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", "Before\n[picture]\nAfter");
  await snap(page, testInfo, "picture-in-text");

  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.html).toMatch(/<div>Before<\/div><div><img [^>]*><\/div><div>After<\/div>/);
  expect(sent.html).not.toContain("data:");
  expect(sent.attachments).toHaveLength(1);
  expect(sent.attachments[0]).toMatchObject({ isInline: true, contentType: "image/png", contentId: shown(sent.html)[0] });
  expect(Buffer.from(sent.attachments[0].content, "base64").subarray(1, 4).toString()).toBe("PNG");
});

test("a draft keeps its pictures, in Outlook too, and one taken out of the text goes", async ({ inbox: page, fake }) => {
  const draft = () => [...fake.state.drafts.values()][0];
  await startNew(page, "Two pictures");
  await pastePicture(page);
  await expect(pictures(page)).toHaveCount(1);
  await page.keyboard.type(" and ");
  await pastePicture(page, "compose-body", 300, 200);
  await expect(pictures(page)).toHaveCount(2);
  await expect.poll(() => draft()?.attachments.length, { timeout: 10_000 }).toBe(2);
  await expect.poll(() => shown(draft().html)).toEqual(draft().attachments.map((a) => a.contentId));
  expect(draft().attachments.every((a) => a.isInline)).toBe(true);

  await page.keyboard.press("Escape");
  await page.keyboard.press("g");
  await page.keyboard.press("d");
  await page.getByTestId("draft-row").click();
  await expect(pictures(page)).toHaveCount(2);
  await loaded(page);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace"); // selected first, or gone already
  await expect(pictures(page)).toHaveCount(1);
  await expect.poll(() => draft().attachments.length, { timeout: 10_000 }).toBe(1);

  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.attachments.map((a: Sent) => a.contentId)).toEqual(shown(sent.html));
  expect(sent.attachments).toHaveLength(1);
});

test("a draft from Outlook comes in with its pictures, and is sent with them", async ({ inbox: page, fake }) => {
  await fake.control("draft", {
    subject: "From Outlook", html: '<div>Chart: <img src="cid:image001.png@01DB" width="40"><img src="https://tracker.example/p.gif"></div>', to: ["priya@fabrikam.io"],
    attachments: [{ name: "image001.png", contentId: "image001.png@01DB" }, { name: "agenda.txt", text: "1. budget" }],
  });
  await syncNow(page, fake);
  await page.keyboard.press("g");
  await page.keyboard.press("d");
  await page.getByTestId("draft-row").click();
  await expect(pictures(page)).toHaveCount(1);
  await loaded(page);
  await expect(page.getByTestId("compose-attachment")).toHaveCount(1); // the picture isn't listed
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type(" as promised");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.html).toContain("as promised");
  expect(shown(sent.html)).toEqual(["image001.png@01DB"]);
  expect(sent.attachments.map((a: Sent) => [a.name, a.isInline])).toEqual([["image001.png", true], ["agenda.txt", false]]);
});

test("of two Outlook pictures with one name, the one taken out of the text isn't sent", async ({ inbox: page, fake }) => {
  await fake.control("draft", {
    subject: "From Outlook", html: '<div>One <img src="cid:one@01DB" width="20"></div><div>Two <img src="cid:two@01DB" width="20"></div>', to: ["priya@fabrikam.io"],
    attachments: [{ name: "image.png", contentId: "one@01DB" }, { name: "image.png", contentId: "two@01DB" }],
  });
  await syncNow(page, fake);
  await page.keyboard.press("g");
  await page.keyboard.press("d");
  await page.getByTestId("draft-row").click();
  await expect(pictures(page)).toHaveCount(2);
  await loaded(page);
  await pictures(page).first().click();
  await page.keyboard.press("Delete");
  await expect(pictures(page)).toHaveCount(1);
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(shown(sent.html)).toEqual(["two@01DB"]);
  expect(sent.attachments.map((a: Sent) => a.contentId)).toEqual(["two@01DB"]);
});

test("a reply's only picture, taken out, comes back with Ctrl+Z and is sent", async ({ inbox: page, fake }) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("r");
  await expect(page.getByTestId("compose-body")).toBeFocused();
  await pastePicture(page);
  await expect(pictures(page)).toHaveCount(1);
  await expect.poll(() => fake.state.drafts.size, { timeout: 10_000 }).toBe(1);
  await pictures(page).click();
  await page.keyboard.press("Delete");
  await expect(pictures(page)).toHaveCount(0);
  // Empty again: it's no draft any more.
  await expect.poll(() => fake.state.drafts.size, { timeout: 10_000 }).toBe(0);
  await page.keyboard.press("Control+z");
  await expect(pictures(page)).toHaveCount(1);
  await loaded(page);
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "reply").length, { timeout: 15_000 }).toBe(1);
  expect(sentOfKind(fake, "reply")[0].attachments).toHaveLength(1);
});

test("Ctrl+Shift+P picks a picture for the text; one inside pasted formatting is left out", async ({ inbox: page }) => {
  await startNew(page, "Picked");
  const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  await page.getByTestId("compose-body").evaluate((el, pixel) => {
    const dt = new DataTransfer();
    dt.setData("text/html", `<p>From a <b>page</b> <img src="data:image/png;base64,${pixel}"></p>`);
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  }, pixel);
  await expect(page.getByTestId("compose-body").locator("strong")).toHaveText("page");
  await expect(pictures(page)).toHaveCount(0);
  const chooser = page.waitForEvent("filechooser");
  await page.keyboard.press("Control+Shift+P");
  await (await chooser).setFiles([{ name: "dot.png", mimeType: "image/png", buffer: Buffer.from(pixel, "base64") }]);
  await expect(pictures(page)).toHaveCount(1);
});

test("typing while a logo is made ready, and setting a link, both leave the signature open and whole", async ({ inbox: page }) => {
  await openSettings(page, "mail");
  const row = page.getByTestId("signature-row");
  const editor = row.getByTestId("rich-editor");
  await editor.click();
  await page.evaluate(() => {
    const make = window.createImageBitmap.bind(window) as (...a: unknown[]) => Promise<ImageBitmap>;
    window.createImageBitmap = (async (...a: unknown[]) => (await new Promise((r) => setTimeout(r, 800)), make(...a))) as typeof createImageBitmap;
  });
  await pastePicture(page, "rich-editor", 400, 100);
  await page.keyboard.type("Boris");
  await expect(editor.getByTestId("text-picture")).toHaveCount(1);
  await expect(editor).toContainText("Boris");
  await page.keyboard.press("Control+k");
  await row.getByTestId("rich-link-input").fill("example.com");
  await row.getByTestId("rich-link-apply").click();
  await expect(row.getByTestId("rich-link-input")).toHaveCount(0);
  await expect(page.getByTestId("signature-editor")).not.toContainText("Saved");
});

test("a signature can have a logo, and it's sent as part of the message", async ({ inbox: page, fake }, testInfo) => {
  await openSettings(page, "mail");
  const editor = page.getByTestId("signature-row").getByTestId("rich-editor");
  await editor.click();
  await page.keyboard.type("Boris Dragon");
  await page.keyboard.press("Enter");
  await pastePicture(page, "rich-editor", 1600, 400);
  await expect(editor.getByTestId("text-picture")).toHaveAttribute("width", "600");
  await snap(page, testInfo, "signature-logo");
  await page.getByTestId("signature-save").click();
  await expect(page.getByTestId("signature-editor")).toContainText("Saved");
  await page.keyboard.press("Escape");

  await startNew(page, "Signed");
  await expect(pictures(page)).toHaveCount(1);
  await page.getByTestId("compose-body").locator("> p").first().click();
  await page.keyboard.type("Hello");
  await snap(page, testInfo, "signature-logo-composer");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.html).not.toContain("data:");
  expect(sent.attachments.map((a: Sent) => [a.contentId, a.isInline])).toEqual([[shown(sent.html)[0], true]]);
});

test.describe("Gmail", () => {
  test.use({ withGmail: true });

  test("a pasted picture is an inline part, in the draft and in what's sent", async ({ inbox: page, gmail }) => {
    await openSettings(page, "apps");
    await page.getByTestId("google-client-id").fill(GOOGLE_CLIENT_ID);
    await page.getByTestId("google-client-secret").fill(GOOGLE_CLIENT_SECRET);
    await page.getByTestId("google-client-save").click();
    await showSettingsPage(page, "accounts");
    await page.getByTestId("account-add-google").click();
    await expect(page.locator(`[data-testid=account-row][data-email="${GMAIL_ACCOUNT.email}"]`)).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    await waitForSyncIdle(page);
    await expect(row(page, "g-thread-trip")).toBeVisible({ timeout: 15_000 });
    await selectWithKeys(page, "g-thread-trip");
    await expect(selectedRow(page)).toHaveAttribute("data-conversation-id", "g-thread-trip");

    await page.keyboard.press("r");
    await expect(page.getByTestId("compose-body")).toBeFocused();
    await pastePicture(page);
    await expect(pictures(page)).toHaveCount(1);
    // Changed in Gmail: the picture is still there when it comes back.
    await expect.poll(() => gmail.state.drafts.size, { timeout: 15_000 }).toBe(1);
    const [id, mid] = [...gmail.state.drafts][0];
    const html = gmail.state.messages.get(mid)!.html!;
    expect(shown(html)).toHaveLength(1);
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await gmail.control("draft-update", { id, html: html.replace("<div><img", "<div>Look: <img") });
    await page.keyboard.press("Control+r");
    await page.keyboard.press("g");
    await page.keyboard.press("d");
    await expect(page.getByTestId("draft-row")).toContainText("Look:", { timeout: 15_000 });
    await page.getByTestId("draft-row").click();
    await loaded(page);

    await page.keyboard.press("Control+Enter");
    await expect.poll(() => gmail.state.sent.filter((s) => s.kind === "send").length, { timeout: 15_000 }).toBe(1);
    const mime = parseMime(gmail.state.sent.find((s) => s.kind === "send")!.raw);
    const sentHtml = leaves(mime).find((l) => l.contentType === "text/html")!.body.toString("utf8");
    const parts = leaves(mime).filter((l) => l.filename);
    expect(parts.map((p) => p.headers["content-id"])).toEqual(shown(sentHtml).map((cid) => `<${cid}>`));
    expect(parts).toHaveLength(1);
    expect(parts[0].headers["content-disposition"]).toContain("inline");
  });
});
