import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test, expect, bodyRequests, messageBody, row, selectedRow, snap, syncNow, waitForQuiet } from "./fixtures";

test("j/k move the selection and Enter/Esc open and close the reader", async ({ inbox: page }) => {
  const rows = page.getByTestId("thread-row");
  await expect(rows.first()).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("j");
  await expect(rows.nth(1)).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("k");
  await expect(rows.first()).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("Enter");
  await expect(page.getByTestId("reader")).toBeVisible();
  await expect(page.getByTestId("reader").locator("h1")).toHaveText("Weird formatting in this one");

  await page.keyboard.press("Escape");
  await expect(page.getByTestId("thread-list")).toBeVisible();
});

test("G and g g jump to the bottom and top", async ({ inbox: page }) => {
  const list = page.getByTestId("thread-list");
  await page.keyboard.press("Shift+G");
  await expect.poll(() => list.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  const last = await page.getByTestId("thread-count").innerText();
  expect(last).toMatch(/\d+ conversations/);
  await expect(selectedRow(page)).not.toHaveAttribute("data-conversation-id", "conv-hostile");

  await page.keyboard.press("g");
  await page.keyboard.press("g");
  await expect(selectedRow(page)).toHaveAttribute("data-conversation-id", "conv-hostile");
  await expect.poll(() => list.evaluate((el) => el.scrollTop)).toBe(0);
});

test("hostile HTML is sanitized before rendering", async ({ inbox: page }, testInfo) => {
  await row(page, "conv-hostile").click();
  await page.keyboard.press("Enter");
  const body = messageBody(page);
  await expect(body.locator("body")).toContainText("Had a look at the numbers");

  const frame = page.locator("[data-testid=message-body]");
  const report = await frame.evaluate((el: HTMLIFrameElement) => {
    const d = el.contentDocument!;
    return {
      scripts: d.querySelectorAll("script").length,
      iframes: d.querySelectorAll("iframe").length,
      handlers: [...d.querySelectorAll("*")].filter((e) => [...e.attributes].some((a) => a.name.startsWith("on"))).length,
      jsLinks: [...d.querySelectorAll("a")].filter((a) => /^javascript:/i.test(a.getAttribute("href") ?? "")).length,
      sandbox: el.getAttribute("sandbox"),
    };
  });
  expect(report).toEqual({ scripts: 0, iframes: 0, handlers: 0, jsLinks: 0, sandbox: "allow-same-origin" });
  expect(await page.evaluate(() => (window as unknown as { __pwned?: boolean }).__pwned)).toBeUndefined();
  await snap(page, testInfo, "sanitized-message");
});

test("remote images are never fetched", async ({ inbox: page, fake }, testInfo) => {
  const pixel = `${fake.origin}/tracking/pixel.gif`;
  const { ids } = await fake.control("deliver", {
    subject: "Tracked newsletter",
    body: `<p>Hello from marketing</p><img src="${pixel}" width="1" height="1"><div style="background:url(${pixel}?css)">x</div>`,
  });
  await syncNow(page, fake);
  await row(page, `conv-${ids[0]}`).click();
  await page.keyboard.press("Enter");
  await expect(messageBody(page).locator("body")).toContainText("Hello from marketing");
  await page.waitForTimeout(500);
  expect(fake.state.requests.filter((r) => r.path.startsWith("/tracking"))).toEqual([]);
  await snap(page, testInfo, "tracked-newsletter");
});

test("plain-text bodies are escaped, not parsed", async ({ inbox: page }) => {
  await row(page, "conv-plain").click();
  await page.keyboard.press("Enter");
  await expect(messageBody(page).locator("pre")).toContainText("<not a tag> & see you Sunday.");
});

test("threads expand the newest message and collapse read ones", async ({ inbox: page }, testInfo) => {
  await row(page, "conv-thread-1").click();
  await page.keyboard.press("Enter");
  const messages = page.getByTestId("message");
  // Four received plus your reply from Sent Items.
  await expect(messages).toHaveCount(5);
  await expect(messages.last()).toContainText("Sent");
  // Newest (your reply) and the one unread message start expanded.
  await expect(page.locator("[data-testid=message][data-expanded=true]")).toHaveCount(2);
  await expect(messages.last()).toHaveAttribute("data-expanded", "true");

  await messages.first().getByTestId("message-header").click();
  await expect(messages.first()).toHaveAttribute("data-expanded", "true");
  await snap(page, testInfo, "thread");
});

test("shortcuts still work after clicking into a message body", async ({ inbox: page }) => {
  await page.keyboard.press("Enter");
  const frame = page.locator("[data-testid=message-body]");
  await expect(messageBody(page).locator("body")).toContainText("Had a look");
  await frame.click({ position: { x: 40, y: 20 } });
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("thread-list")).toBeVisible();
});

test("the ? overlay lists registered shortcuts", async ({ inbox: page }, testInfo) => {
  await page.keyboard.press("?");
  const help = page.getByTestId("shortcut-help");
  await expect(help).toContainText("Next conversation");
  await expect(help).toContainText("Sync now");
  await snap(page, testInfo, "shortcut-help");
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
});

test("a failed body fetch shows an error instead of hanging", async ({ inbox: page, fake }) => {
  // New mail whose body the server refuses to hand over, so prefetch can't cache it either.
  const { ids } = await fake.control("deliver", { subject: "Unlucky" });
  await fake.control("config", { failBody: true });
  await syncNow(page, fake);
  await row(page, `conv-${ids[0]}`).click();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("message-body-error")).toContainText("Body fetch failed");
});

test("bodies are prefetched after sync, so opening needs no network", async ({ inbox: page, fake }) => {
  // The first sync already pulled the newest bodies.
  expect(bodyRequests(fake, "msg-hostile")).toHaveLength(1);

  // New mail gets prefetched on the sync that brings it in.
  const { ids } = await fake.control("deliver", { subject: "Fresh off the press" });
  await syncNow(page, fake);
  await waitForQuiet(fake);
  expect(bodyRequests(fake, ids[0])).toHaveLength(1);

  const before = fake.state.requests.length;
  await row(page, `conv-${ids[0]}`).click();
  await page.keyboard.press("Enter");
  await expect(messageBody(page).locator("body")).toContainText("Just landed in your inbox.");
  expect(bodyRequests(fake, ids[0], before)).toEqual([]);
});

test("showing a quote that sits in one of the sender's links doesn't open the link", async ({ inbox: page, fake, app }) => {
  await fake.control("deliver", { subject: "RE: Rooms", conversationId: "conv-rooms", receivedAt: new Date(Date.now() - 3_600_000).toISOString(), body: "<p>Which one?</p>" });
  await fake.control("deliver", { subject: "RE: Rooms", conversationId: "conv-rooms", body: `<p>The big one.</p><a href="https://tracker.example/x"><blockquote type="cite">Which one?</blockquote></a>` });
  await syncNow(page, fake);
  await row(page, "conv-rooms").click();
  await page.keyboard.press("Enter");
  const reply = page.getByTestId("message-body").last().contentFrame();
  await reply.getByTestId("quote-toggle").click();
  await expect(reply.getByText("Which one?")).toBeVisible();
  await page.waitForTimeout(500);
  expect(await readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toBe("");
  // The link itself still works.
  await reply.getByText("Which one?").click();
  await expect.poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toContain("tracker.example");
});

test("what a reply quotes is folded away, and q or its button shows it", async ({ inbox: page, fake }, testInfo) => {
  const head = "<b>From:</b> Sam Carter<br><b>Sent:</b> Monday<br><b>To:</b> Boris<br><b>Subject:</b> Venue";
  const outlook = `<p>Friday works for me.</p><div id="appendonsend"></div><hr style="display:inline-block;width:98%"><div id="divRplyFwdMsg" dir="ltr">${head}</div><p>Which day suits you?</p>`;
  // The first one repeats a message that isn't here, so it shows whole.
  await fake.control("deliver", { subject: "RE: Venue", conversationId: "conv-venue", receivedAt: new Date(Date.now() - 3_600_000).toISOString(), body: `<p>Which day suits you?</p><blockquote type="cite">We need a venue.</blockquote>` });
  await fake.control("deliver", { subject: "RE: Venue", conversationId: "conv-venue", body: outlook });
  await syncNow(page, fake);
  await row(page, "conv-venue").click();
  await page.keyboard.press("Enter");
  const bodies = page.getByTestId("message-body");
  await expect(bodies).toHaveCount(2);
  const [first, reply] = [bodies.first().contentFrame(), bodies.last().contentFrame()];
  await expect(first.getByText("We need a venue.")).toBeVisible();
  await expect(first.getByTestId("quote-toggle")).toHaveCount(0);
  await expect(reply.getByText("Friday works for me.")).toBeVisible();
  await expect(reply.getByText("Which day suits you?")).toBeHidden();
  await expect(bodies.last()).toHaveAttribute("data-ready", "true");
  const height = () => bodies.last().evaluate((el) => el.clientHeight);
  const folded = await height();
  await snap(page, testInfo, "quote-folded");

  await page.keyboard.press("q");
  await expect(reply.getByText("Which day suits you?")).toBeVisible();
  await expect.poll(height).toBeGreaterThan(folded);
  await snap(page, testInfo, "quote-shown");
  await page.keyboard.press("q");
  await expect(reply.getByText("Which day suits you?")).toBeHidden();
  await expect.poll(height).toBe(folded);

  await reply.getByTestId("quote-toggle").click();
  await expect(reply.getByText("Which day suits you?")).toBeVisible();
  // The keys still work after the click, and search still finds what's folded.
  await page.keyboard.press("Escape");
  await page.keyboard.press("/");
  await page.keyboard.type("which day suits");
  await expect(row(page, "conv-venue")).toBeVisible();
});

test("a forward shows what it brings along", async ({ inbox: page, fake }) => {
  await fake.control("deliver", { subject: "Venue", conversationId: "conv-fw", receivedAt: new Date(Date.now() - 3_600_000).toISOString() });
  await fake.control("deliver", { subject: "FW: Venue", conversationId: "conv-fw", body: `<p>FYI</p><div id="divRplyFwdMsg"><b>From:</b> Ana</div><p>The hall is free.</p>` });
  await syncNow(page, fake);
  await row(page, "conv-fw").click();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("message-body").last().contentFrame().getByText("The hall is free.")).toBeVisible();
});
