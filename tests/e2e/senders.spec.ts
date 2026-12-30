// Muted conversations, blocked senders, and senders whose images always load.

import { test, expect, folderConversations, messageBody, openSettings, row, selectWithKeys, snap, syncNow, toasts } from "./fixtures";

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];
const folderOf = async (fake: Fake, id: string) => (await fake.control(`message?id=${id}`)).parentFolderId as string;
const inFolder = (fake: Fake, id: string, folder: string) => expect.poll(() => folderOf(fake, id), { timeout: 10_000 }).toBe(`AAMkAGI2-${folder}`);

test("M mutes a conversation: it's archived, and new replies skip the inbox without a notification", async ({ inbox: page, fake, app }, testInfo) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("Shift+M");
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect(page.getByTestId("toast")).toContainText("Muted. New replies skip your inbox.");
  await inFolder(fake, "msg-plain", "archive");

  const { ids: [reply] } = await fake.control("deliver", { subject: "Re: Weekend plans", conversationId: "conv-plain", from: ["Mum", "mum@outlook.com"] });
  const { ids: [other] } = await fake.control("deliver", { subject: "Lunch", from: ["Mum", "mum@outlook.com"] });
  await syncNow(page, fake);
  await expect(row(page, `conv-${other}`), "other mail from her still comes").toBeVisible();
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await inFolder(fake, reply, "archive");
  await expect.poll(async () => (await toasts(app)).length).toBe(1);
  expect((await toasts(app))[0].body).toContain("Lunch");

  // In Done it says it's muted, and there it can be unmuted.
  await page.getByTestId("rail-mailbox-done").click();
  await expect(row(page, "conv-plain").getByTestId("thread-muted")).toBeVisible();
  await row(page, "conv-plain").click();
  await expect(page.getByTestId("reader-muted")).toBeVisible();
  await snap(page, testInfo, "muted");
  await page.getByTestId("reader-unmute").click();
  await expect(page.getByTestId("reader-muted")).toHaveCount(0);
  await expect(page.getByTestId("reader"), "still reading it").toBeVisible();
  await page.keyboard.press("Escape");
  await page.getByTestId("rail-mailbox-inbox").click();
  await fake.control("deliver", { subject: "Re: Weekend plans", conversationId: "conv-plain", from: ["Mum", "mum@outlook.com"] });
  await syncNow(page, fake);
  await expect(row(page, "conv-plain")).toBeVisible();
});

test("z takes a mute back: the conversation, and what comes next", async ({ inbox: page, fake }) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("Shift+M");
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await page.keyboard.press("z");
  await expect(row(page, "conv-plain")).toBeVisible();
  await expect(row(page, "conv-plain").getByTestId("thread-muted")).toHaveCount(0);
  const { ids } = await fake.control("deliver", { subject: "Re: Weekend plans", conversationId: "conv-plain" });
  await syncNow(page, fake);
  await expect(row(page, "conv-plain")).toHaveAttribute("data-unread", "true");
  await page.waitForTimeout(2500); // past the outbox's grace period
  expect(await folderOf(fake, ids[0])).toBe("AAMkAGI2-inbox");
});

test("B blocks a sender: their mail goes to Junk, nobody else's does, and Settings can unblock them", async ({ inbox: page, fake }, testInfo) => {
  await fake.control("deliver", { subject: "Fence", conversationId: "conv-fence", from: ["Pat Sales", "Pat@pushy.example"], receivedAt: new Date(Date.now() - 120_000).toISOString() });
  await fake.control("deliver", { subject: "Re: Fence", conversationId: "conv-fence", from: ["Mum", "mum@outlook.com"], receivedAt: new Date(Date.now() - 60_000).toISOString() });
  await syncNow(page, fake);
  await row(page, "conv-fence").click();
  await expect(page.getByTestId("message")).toHaveCount(2);
  await page.keyboard.press(","); // onto Pat's
  await page.keyboard.press("Shift+B");
  await expect(page.getByTestId("toast")).toContainText("Blocked pat@pushy.example");
  // Mum's message stays, and so do you.
  await expect(page.getByTestId("message")).toHaveCount(1);
  await expect(page.getByTestId("message")).toContainText("Mum");
  await page.keyboard.press("Escape");

  const { ids: [junk] } = await fake.control("deliver", { subject: "Gutters", conversationId: "conv-gutters", from: ["Pat Sales", "pat@pushy.example"] });
  await syncNow(page, fake);
  await expect(row(page, "conv-gutters")).toHaveCount(0);
  await inFolder(fake, junk, "junk");
  expect(await folderConversations(page, "junkemail")).toContain("conv-gutters");
  await page.getByTestId("rail-mailbox-junk").click();
  await row(page, "conv-gutters").click();
  await expect(page.getByTestId("message-blocked")).toContainText("You've blocked pat@pushy.example");
  await snap(page, testInfo, "blocked");
  await page.keyboard.press("Escape");
  await page.getByTestId("rail-mailbox-inbox").click();

  await openSettings(page, "mail");
  await expect(page.getByTestId("blocked-sender")).toHaveText(/pat@pushy\.example/);
  await page.getByTestId("blocked-sender").scrollIntoViewIfNeeded();
  await snap(page, testInfo, "blocked-settings");
  await page.getByTestId("blocked-sender-remove").click();
  await expect(page.getByTestId("blocked-sender")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await fake.control("deliver", { subject: "Sorry", conversationId: "conv-sorry", from: ["Pat Sales", "pat@pushy.example"] });
  await syncNow(page, fake);
  await expect(row(page, "conv-sorry")).toBeVisible();
});

test("blocking the only sender of an open conversation moves on, and z brings it all back", async ({ inbox: page, fake }) => {
  await fake.control("deliver", { subject: "Fence", conversationId: "conv-fence", from: ["Pat Sales", "pat@pushy.example"] });
  await syncNow(page, fake);
  await row(page, "conv-fence").click();
  await page.getByTestId("reader-more").click();
  await expect(page.getByTestId("reader-block")).toContainText("Block pat@pushy.example");
  await page.getByTestId("reader-block").click();
  await expect(page.getByTestId("reader").locator("h1")).toHaveText("Weird formatting in this one");
  await page.keyboard.press("z");
  await page.keyboard.press("Escape");
  await expect(row(page, "conv-fence")).toBeVisible();
  await fake.control("deliver", { subject: "Gutters", conversationId: "conv-gutters", from: ["Pat Sales", "pat@pushy.example"] });
  await syncNow(page, fake);
  await expect(row(page, "conv-gutters")).toBeVisible();
});

test("mail you deleted elsewhere before PeetMail could move it stays deleted", async ({ inbox: page, fake }) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("Shift+M");
  await inFolder(fake, "msg-plain", "archive");
  // The server can't take changes when the reply comes in, and you delete it in Outlook.
  await fake.control("config", { failWrites: 503 });
  const { ids: [reply] } = await fake.control("deliver", { subject: "Re: Weekend plans", conversationId: "conv-plain" });
  await syncNow(page, fake);
  await expect.poll(() => folderConversations(page, "archive")).toContain("conv-plain");
  await fake.control("move", { id: reply, folder: "deleteditems" });
  await fake.control("config", { failWrites: 0 });
  await syncNow(page, fake);
  await expect.poll(() => folderConversations(page, "deleteditems"), { timeout: 20_000 }).toContain("conv-plain");
  expect(await folderOf(fake, reply)).toBe("AAMkAGI2-deleted");
});

test("images from a sender you trust always load, but not in Junk, and I stops it", async ({ inbox: page, fake }, testInfo) => {
  const news = (subject: string, folder?: string) =>
    fake.control("deliver", { subject, conversationId: `conv-${subject}`, folder, from: ["The Weekly", "News@weekly.example"], body: `<p>Issue ${subject}</p><img src="${fake.origin}/img/${subject}.png" width="40" height="40">` });
  const fetched = (subject: string) => fake.state.requests.filter((r) => r.path === `/img/${subject}.png`).length;
  await news("one");
  await news("two");
  await news("spoofed", "junkemail");
  await syncNow(page, fake);
  await row(page, "conv-one").click();
  await expect(messageBody(page).getByText("Issue one")).toBeVisible();
  await expect(messageBody(page).locator("img")).not.toHaveAttribute("src", /^data:/);
  await snap(page, testInfo, "images-hidden");
  await page.getByTestId("always-load-images").click();
  await expect(messageBody(page).locator("img")).toHaveAttribute("src", /^data:image\/png/);
  await expect(page.getByTestId("load-images")).toHaveCount(0);
  await page.keyboard.press("Escape");

  await row(page, "conv-two").click();
  await expect(messageBody(page).locator("img")).toHaveAttribute("src", /^data:image\/png/);
  await page.keyboard.press("Escape");

  // Anyone can write a trusted address in From.
  await page.getByTestId("rail-mailbox-junk").click();
  await row(page, "conv-spoofed").click();
  await expect(messageBody(page).getByText("Issue spoofed")).toBeVisible();
  await expect(page.getByTestId("load-images")).toBeVisible();
  await expect(page.getByTestId("always-load-images")).toHaveCount(0);
  await page.waitForTimeout(500);
  expect(fetched("spoofed")).toBe(0);
  await page.keyboard.press("Escape");
  await page.getByTestId("rail-mailbox-inbox").click();

  await row(page, "conv-two").click();
  await expect(messageBody(page).locator("img")).toHaveAttribute("src", /^data:/);
  await page.keyboard.press("Shift+I");
  await expect(messageBody(page).locator("img")).not.toHaveAttribute("src", /^data:/);
  await openSettings(page, "mail");
  await expect(page.getByTestId("image-sender")).toHaveCount(0);
});
