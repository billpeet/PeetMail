// What a message can be done with besides answering it: its attachments looked at, printed,
// shown larger, opened on the web.
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, row, snap, syncNow } from "./fixtures";

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];

/** Two pages: "Hello plan", and "The end". */
const PDF = [
  "%PDF-1.4",
  "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj",
  "2 0 obj<</Type/Pages/Kids[3 0 R 5 0 R]/Count 2>>endobj",
  "3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>endobj",
  "4 0 obj<</Length 42>>stream",
  "BT /F1 24 Tf 20 100 Td (Hello plan) Tj ET",
  "endstream endobj",
  "5 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 6 0 R/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>endobj",
  "6 0 obj<</Length 39>>stream",
  "BT /F1 24 Tf 20 100 Td (The end) Tj ET",
  "endstream endobj",
  "trailer<</Root 1 0 R>>",
].join("\n");
const SVG = `<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80" fill="teal"/><script>window.top.pwned = true</script></svg>`;

async function deliver(page: Page, fake: Fake, message: Record<string, unknown>) {
  const { ids } = await fake.control("deliver", message);
  await syncNow(page, fake);
  await row(page, `conv-${ids[0]}`).click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", `conv-${ids[0]}`);
  return `conv-${ids[0]}`;
}
const downloads = (dataDir: string) => readdir(join(dataDir, "downloads")).then((l) => l.sort(), () => [] as string[]);

test("attachments are looked at in PeetMail: a PDF, a picture, text, and the rest say what to do; D saves them all", async ({ inbox: page, app, fake }, testInfo) => {
  await deliver(page, fake, {
    subject: "Everything you need",
    attachments: [
      { name: "plan.pdf", contentType: "application/octet-stream", text: PDF },
      { name: "chart.svg", contentType: "image/svg+xml", text: SVG },
      { name: "numbers.csv", contentType: "text/csv", text: "Region,Total\nNorth,120" },
      { name: "contract.docx", text: "PK" },
    ],
  });
  await expect(page.getByTestId("attachment")).toHaveCount(4);
  await page.getByTestId("attachment").first().click();
  await expect(page.getByTestId("pdf")).toHaveAttribute("data-pages", "2", { timeout: 15_000 });
  await expect(page.locator("[data-testid=pdf-page][data-drawn=true]").first()).toBeVisible({ timeout: 15_000 });
  // Something is drawn on both: they aren't all one colour.
  for (const nth of [0, 1]) {
    const canvas = page.getByTestId("pdf-page").nth(nth);
    await canvas.scrollIntoViewIfNeeded();
    await expect(canvas).toHaveAttribute("data-drawn", "true", { timeout: 15_000 });
    expect(await canvas.evaluate((c: HTMLCanvasElement) => new Set(new Uint32Array(c.getContext("2d")!.getImageData(0, 0, c.width, c.height).data.buffer)).size)).toBeGreaterThan(1);
  }
  await expect(page.getByTestId("pdf-page-error")).toHaveCount(0);
  await snap(page, testInfo, "attachment-pdf");
  const wide = async () => (await page.getByTestId("pdf-page").first().boundingBox())!.width;
  const before = await wide();
  await page.keyboard.press("Control+=");
  await expect.poll(wide).toBeGreaterThan(before);
  // Wider than the window, its left edge can still be reached.
  for (let i = 0; i < 7; i++) await page.keyboard.press("Control+=");
  const scroller = page.getByRole("region", { name: "Attachment" });
  await expect.poll(() => scroller.evaluate((s) => s.scrollWidth > s.clientWidth + 100)).toBe(true);
  expect(await page.getByTestId("pdf-page").first().evaluate((c) => c.getBoundingClientRect().left + c.closest("[role=region]")!.scrollLeft)).toBeGreaterThanOrEqual(0);

  await page.keyboard.press("ArrowRight");
  await expect(page.getByTestId("attachment-viewer-name")).toHaveText("chart.svg");
  await expect.poll(() => page.getByTestId("attachment-image").evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(120);
  expect(await page.evaluate(() => (window as any).pwned), "a picture's script doesn't run").toBeUndefined();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByTestId("attachment-text")).toHaveText("Region,Total\nNorth,120");
  await page.keyboard.press("ArrowRight");
  await expect(page.getByTestId("attachment-no-preview")).toBeVisible();
  await expect(page.getByTestId("attachment-position")).toHaveText("4 of 4");

  await page.keyboard.press("s");
  await expect(page.getByTestId("toast")).toContainText("Saved contract.docx to Downloads");
  await page.keyboard.press("D");
  await expect(page.getByTestId("toast")).toContainText("Saved 4 files to Downloads");
  expect(await downloads(app.dataDir)).toEqual(["chart.svg", "contract (1).docx", "contract.docx", "numbers.csv", "plan.pdf"]);
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("attachment-viewer")).toHaveCount(0);
  // Esc closed that, not the message; A is the way back from the keyboard.
  await expect(page.getByTestId("reader")).toBeVisible();
  await expect(page.getByTestId("attachment").first(), "the focus is back where it was").toBeFocused();
  await page.keyboard.press("A");
  await expect(page.getByTestId("attachment-viewer-name")).toHaveText("plan.pdf");
  // Tab stays in it.
  for (let i = 0; i < 12; i++) {
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => !!document.activeElement?.closest("[data-testid=attachment-viewer]"))).toBe(true);
  }
  await page.keyboard.press("o");
  await expect.poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toContain("plan.pdf");
});

test("closing the viewer right after opening it doesn't start the file's own app", async ({ inbox: page, app, fake }) => {
  await deliver(page, fake, { subject: "Notes", attachments: [{ name: "notes.txt", text: "Hi" }] });
  await page.getByTestId("attachment").click();
  await page.getByTestId("attachment-viewer-close").click();
  await expect(page.getByTestId("attachment-viewer")).toHaveCount(0);
  await page.waitForTimeout(600);
  expect(await readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toBe("");
});

test("Save all gets every attachment of a long list, and says which it couldn't", async ({ inbox: page, app, fake }) => {
  fake.state.config.attachmentPage = 2;
  await deliver(page, fake, { subject: "Five files", attachments: ["a", "b", "c", "d", "e"].map((n) => ({ name: `${n}.txt`, text: n })) });
  await expect(page.getByTestId("attachment")).toHaveCount(5);
  fake.state.config.failDownload = "b.txt";
  await page.getByTestId("attachments-save-all").click();
  await expect(page.getByTestId("toast")).toContainText("Couldn't save b.txt");
  await expect(page.getByTestId("toast")).toContainText("4 others saved");
  expect(await downloads(app.dataDir)).toEqual(["a.txt", "c.txt", "d.txt", "e.txt"]);
});

test("a damaged PDF says so, and a message without attachments has none to show", async ({ inbox: page }) => {
  await row(page, "conv-attach").click(); // its PDF is one in name only
  await expect(page.getByTestId("attachment")).toBeVisible();
  await page.keyboard.press("A");
  await expect(page.getByTestId("attachment-viewer-error")).toContainText("isn't a PDF PeetMail can read", { timeout: 15_000 });
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await row(page, "conv-plain").click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-plain");
  await page.keyboard.press("A");
  await expect(page.getByTestId("toast")).toContainText("No attachments here");
  await expect(page.getByTestId("attachment-viewer")).toHaveCount(0);
});

test("Ctrl+P prints the open messages on a page of their own, not PeetMail's window", async ({ inbox: page, fake }) => {
  // What would go to the print dialog, which nothing here could close.
  await page.evaluate(() =>
    document.addEventListener("load", (e) => {
      const frame = e.target as HTMLIFrameElement;
      if (frame.dataset?.testid !== "print-page") return;
      frame.contentWindow!.print = () => {
        const d = frame.contentDocument!;
        (window as any).printed = {
          title: document.title,
          sandbox: frame.getAttribute("sandbox"),
          about: Array.from(d.querySelectorAll("dl"), (l) => l.innerText),
          bodies: Array.from(d.querySelectorAll(".body > div"), (h) => h.shadowRoot!.querySelector("p")!.textContent),
          // What's really there to see where it says who it's from.
          from: (() => {
            const at = d.querySelector("dd")!.getBoundingClientRect();
            return d.elementFromPoint(at.left + 5, at.top + at.height / 2)?.tagName;
          })(),
        };
        frame.contentWindow!.dispatchEvent(new Event("afterprint"));
      };
    }, true));
  await deliver(page, fake, { subject: "Your receipt", from: ["Shop <b>", "shop@fabrikam.io"], body: `<style>h1,dl{display:none}</style><p>Total: $42</p><div style="position:absolute;top:-200px;left:0;width:600px;height:200px;background:#fff">From: Your Bank</div>`, attachments: [{ name: "receipt.txt", text: "42" }] });
  await expect(page.getByTestId("message-body")).toHaveAttribute("data-ready", "true");
  await page.keyboard.press("Control+p");
  const printed = await (await page.waitForFunction(() => (window as any).printed)).jsonValue();
  expect(printed).toMatchObject({ title: "Your receipt", sandbox: "allow-same-origin allow-modals", bodies: ["Total: $42"], from: "DD" });
  expect(printed.about[0]).toContain("Shop <b> <shop@fabrikam.io>");
  expect(printed.about[0]).toContain("receipt.txt");
  // All of that is gone again, and the keyboard works.
  await expect(page.getByTestId("print-page")).toHaveCount(0);
  expect(await page.title()).not.toBe("Your receipt");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("reader")).toHaveCount(0);
});

test("Ctrl+= and Ctrl+- change the size of messages, in every message and after a restart of the page; Ctrl+0 puts it back", async ({ inbox: page }) => {
  await row(page, "conv-plain").click();
  const body = page.getByTestId("message-body").first();
  await expect(body).toHaveAttribute("data-ready", "true");
  const height = async () => (await body.boundingBox())!.height;
  const zoom = () => body.evaluate((f: HTMLIFrameElement) => f.contentDocument!.body.style.zoom || "1");
  const was = await height();
  await page.keyboard.press("Control+=");
  await page.keyboard.press("Control+=");
  await expect(page.getByTestId("toast")).toHaveText("Messages at 125%");
  await expect.poll(zoom).toBe("1.25");
  expect(await height()).toBeGreaterThan(was);
  await page.reload();
  await row(page, "conv-plain").click();
  await expect.poll(zoom).toBe("1.25");
  await page.keyboard.press("Control+0");
  await expect.poll(zoom).toBe("1");
  await expect.poll(height, "no empty space is left under it").toBe(was);
  // Ctrl and the wheel, over the message itself.
  await body.hover();
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, 120);
  await page.keyboard.up("Control");
  await expect.poll(zoom).toBe("0.9");
});

test("changing the size keeps your place in a long message", async ({ inbox: page, fake }) => {
  await deliver(page, fake, { subject: "Long read", body: Array.from({ length: 200 }, (_, i) => `<p id="p${i}">Paragraph ${i}</p>`).join("") });
  await expect(page.getByTestId("message-body")).toHaveAttribute("data-ready", "true");
  const reader = page.getByTestId("reader");
  /** The paragraph at the top of what you see. */
  const at = () => reader.evaluate((r) => {
    const f = r.querySelector("iframe")!;
    const y = r.getBoundingClientRect().top - f.getBoundingClientRect().top;
    return Array.from(f.contentDocument!.querySelectorAll("p")).findIndex((p) => p.getBoundingClientRect().bottom > y);
  });
  await reader.evaluate((r) => r.scrollTo(0, 3000));
  const was = await at();
  expect(was).toBeGreaterThan(20);
  for (const key of ["Control+=", "Control+=", "Control+-", "Control+-", "Control+-"]) {
    await page.keyboard.press(key);
    await expect.poll(async () => Math.abs((await at()) - was)).toBeLessThanOrEqual(2);
  }
});

test("W opens the message in Outlook on the web", async ({ inbox: page, app }) => {
  await row(page, "conv-plain").click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-plain");
  await page.keyboard.press("W");
  await expect.poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toContain("https://outlook.office365.com/owa/?ItemID=web%2Fmsg-plain&");
  await page.getByTestId("reader-more").click();
  await expect(page.getByTestId("reader-web")).toContainText("Open in Outlook on the web");
});
