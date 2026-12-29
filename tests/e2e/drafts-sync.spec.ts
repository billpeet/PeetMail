import { closed, test, expect, row, syncNow, waitForSyncIdle } from "./fixtures";
import type { Page } from "@playwright/test";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { killTree, launchApp } from "../harness/app.ts";

type Sent = Record<string, any>;
type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];
const sentOfKind = (fake: Fake, kind: string) => fake.state.sent.filter((s: Sent) => s.kind === kind);
const serverDrafts = (fake: Fake) => [...fake.state.drafts.values()];
const draftRows = (page: Page) => page.getByTestId("draft-row");
const contents = (list: Sent[], key = "contentBytes") => list.map((a) => `${a.name}: ${Buffer.from(a[key], "base64")}`).sort();
const text = (name: string, content: string | Buffer) => ({ name, mimeType: "text/plain", buffer: Buffer.from(content) });
const addresses = (list: Sent[]) => list.map((r) => r.emailAddress.address);

/** `syncNow` while a composer is open: it has the keyboard then. */
async function syncBehind(page: Page) {
  await page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke("sync_now"));
  await waitForSyncIdle(page);
}

async function goToDrafts(page: Page) {
  await page.keyboard.press("g");
  await page.keyboard.press("d");
  await expect(page.getByTestId("drafts")).toBeVisible();
}

test("a draft written here goes to Outlook's Drafts, follows its edits, and leaves when discarded", async ({ inbox: page, fake }) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-show-bcc").click();
  await page.getByTestId("compose-bcc").fill("sam.carter@contoso.com");
  await page.getByTestId("compose-subject").fill("Budget");
  await page.getByTestId("compose-file-input").setInputFiles([{ name: "plan.txt", mimeType: "text/plain", buffer: Buffer.from("the plan") }]);
  await page.getByTestId("compose-body").click();
  await page.keyboard.type("First go");

  // One push for the burst of typing, a few seconds later.
  await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(1);
  await expect.poll(() => serverDrafts(fake)[0].html, { timeout: 10_000 }).toContain("First go");
  const d = serverDrafts(fake)[0];
  expect(d.subject).toBe("Budget");
  expect(addresses(d.to)).toEqual(["priya@fabrikam.io"]);
  expect(addresses(d.bcc)).toEqual(["sam.carter@contoso.com"]);
  expect(d.attachments.map((a: Sent) => a.name)).toEqual(["plan.txt"]);
  expect(sentOfKind(fake, "draft-create")).toHaveLength(1);

  await page.keyboard.type(", then better");
  await expect.poll(() => serverDrafts(fake)[0]?.html, { timeout: 10_000 }).toContain("First go, then better");
  expect(sentOfKind(fake, "draft-create")).toHaveLength(1); // updated, not made again

  await page.keyboard.press("Control+Shift+D");
  await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(0);
});

test("sending a draft takes it out of Outlook's Drafts too", async ({ inbox: page, fake }) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-subject").fill("Soon");
  await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(1);
  await page.getByTestId("compose-body").click();
  await page.keyboard.type("Sent from a draft");
  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(0);
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(page.getByTestId("drafts-empty")).toBeVisible();
});

test("a reply drafted here is Outlook's own reply draft, in the conversation", async ({ inbox: page, fake }) => {
  await row(page, "conv-plain").click();
  await page.keyboard.press("Enter");
  await page.keyboard.press("r");
  await expect(page.getByTestId("compose-body")).toBeFocused();
  await page.keyboard.type("Thinking about it");
  await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(1);
  expect(sentOfKind(fake, "draft-create")[0].from).toBe("createReply");
  expect(serverDrafts(fake)[0].messageId).toBe("msg-plain");
  await expect.poll(() => serverDrafts(fake)[0].html, { timeout: 10_000 }).toContain("Thinking about it");
});

test("drafts written in Outlook come in, follow Outlook's edits and deletes, attachments included", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", {
    subject: "From Outlook", html: "<div><p class=MsoNormal>Started on my <b>laptop</b></p></div>", to: ["priya@fabrikam.io"],
    attachments: [{ name: "agenda.txt", text: "1. budget" }],
  });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await expect(draftRows(page)).toContainText("From Outlook");
  await expect(draftRows(page)).toContainText("Started on my laptop");

  await page.keyboard.press("Enter");
  await expect(page.getByTestId("compose-to")).toHaveValue("priya@fabrikam.io");
  await expect(page.getByTestId("compose-body").locator("b, strong")).toHaveText("laptop");
  await expect(page.getByTestId("compose-attachment")).toContainText("agenda.txt");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("composer")).toHaveCount(0);

  await fake.control("draft-update", { id, subject: "From Outlook, edited" });
  await syncNow(page, fake);
  await expect(draftRows(page)).toContainText("From Outlook, edited");

  await fake.control("draft-remove", { id });
  await syncNow(page, fake);
  await expect(page.getByTestId("drafts-empty")).toBeVisible();
});

test("closing a draft without changing it doesn't save over a newer edit from Outlook", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Shared", html: "<div>v1</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1); // Enter opens nothing while the list is empty
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("compose-subject")).toHaveValue("Shared");
  await fake.control("draft-update", { id, html: "<div>v2 from Outlook</div>" });
  await page.keyboard.press("Escape");
  await syncNow(page, fake);
  await expect(draftRows(page)).toContainText("v2 from Outlook");
  await page.waitForTimeout(4000); // past any push
  expect(fake.state.drafts.get(id)?.html).toContain("v2 from Outlook");
});

test("the last save wins: an edit here beats an older edit in Outlook", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Race", html: "<div>start</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1); // Enter opens nothing while the list is empty
  await page.keyboard.press("Enter");
  await fake.control("draft-update", { id, html: "<div>outlook's edit</div>" });
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("End");
  await page.keyboard.type(" and mine");
  await expect(page.getByTestId("compose-hint")).toHaveText("Draft saved");
  // A sync before the push: the local edit stays.
  await syncNow(page, fake);
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", "start and mine");
  await expect.poll(() => fake.state.drafts.get(id)?.html, { timeout: 10_000 }).toContain("start and mine");
});

test("a draft from Outlook is sent through Outlook's copy", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1); // Enter opens nothing while the list is empty
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("End");
  await page.keyboard.type(", see you then");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  expect(sentOfKind(fake, "new")[0].html).toContain("Hi Priya, see you then");
  expect(fake.state.requests.some((r) => r.method === "POST" && r.path.endsWith(`/messages/${id}/send`))).toBe(true);
  expect(fake.state.drafts.size).toBe(0);
});

test("a file of a draft from Outlook swapped for a corrected one of the same name is the one that's sent", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: "notes.txt", text: "notes" }, { name: "plan.txt", text: "old" }] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  const files = page.getByTestId("compose-attachment");
  await expect(files).toHaveCount(2);
  await files.filter({ hasText: "plan.txt" }).getByRole("button").last().click();
  await expect(files).toHaveCount(1);
  await page.getByTestId("compose-file-input").setInputFiles([{ name: "plan.txt", mimeType: "text/plain", buffer: Buffer.from("corrected") }]);
  await expect(files).toHaveCount(2);
  // In Outlook too, once it's saved.
  await expect.poll(() => contents(serverDrafts(fake)[0].attachments, "contentBytes"), { timeout: 10_000 }).toEqual(["notes.txt: notes", "plan.txt: corrected"]);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(["notes.txt: notes", "plan.txt: corrected"]);
});

test("a file swapped while the old one was still going up to Outlook is the one that's sent", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  const files = page.getByTestId("compose-attachment");
  await fake.control("config", { slowAttachment: 3000 });
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "old")]);
  await expect.poll(() => serverDrafts(fake)[0].attachments.length, { timeout: 10_000 }).toBe(1); // no answer yet
  await fake.control("config", { slowAttachment: 0 });
  await files.getByRole("button").last().click();
  await expect(files).toHaveCount(0);
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "corrected")]);
  await expect(files).toHaveCount(1);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(["plan.txt: corrected"]);
});

test("a file whose upload lost its answer is in Outlook's draft once", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: "agenda.txt", text: "1. budget" }] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await fake.control("config", { loseAttachmentAnswer: 1 });
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "the plan")]);
  await expect.poll(() => fake.state.config.loseAttachmentAnswer, { timeout: 10_000 }).toBe(0);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(["agenda.txt: 1. budget", "plan.txt: the plan"]);
});

test("a file Outlook took while saying it was busy is there once", async ({ inbox: page, fake }) => {
  await fake.control("config", { busyAttachment: 1 });
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "the plan")]);
  const added = () => fake.state.requests.filter((r) => r.method === "POST" && r.path.endsWith("/attachments")).length;
  await expect.poll(added, { timeout: 20_000 }).toBe(2);
  await expect.poll(() => contents(serverDrafts(fake)[0].attachments), { timeout: 5000 }).toEqual(["plan.txt: the plan"]);
});

test("a file of the same name attached in Outlook while one's answer was lost stays, and comes in", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await fake.control("config", { loseAttachmentAnswer: 1 });
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "the plan")]);
  await expect.poll(() => fake.state.config.loseAttachmentAnswer, { timeout: 10_000 }).toBe(0);
  await fake.control("draft-update", { id, attach: { name: "plan.txt", text: "Outlook's" } });
  const both = ["plan.txt: Outlook's", "plan.txt: the plan"];
  // (The fake lists only requests it answered.)
  await expect.poll(() => fake.state.requests.filter((r) => r.method === "POST" && r.path.endsWith("/attachments")).length, { timeout: 20_000 }).toBe(1);
  await expect.poll(() => contents(serverDrafts(fake)[0].attachments)).toEqual(both);
  await page.waitForTimeout(1500); // noted
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("composer")).toHaveCount(0);
  await syncNow(page, fake);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("compose-attachment")).toHaveCount(2);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(both);
});

test("a file attached in Outlook to a draft that's open here shows, and stays when you write on", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: "plan.txt", text: "the plan" }] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  const files = page.getByTestId("compose-attachment");
  await expect(files).toHaveCount(1);
  await fake.control("draft-update", { id, attach: { name: "photo.txt", text: "from my phone" } });
  const subject = async (s: string) => {
    await page.getByTestId("compose-subject").fill(s);
    await expect.poll(() => serverDrafts(fake)[0].subject, { timeout: 10_000 }).toBe(s);
    await page.waitForTimeout(1500); // noted
  };
  await subject("One");
  await syncBehind(page);
  await expect(files).toHaveCount(2);
  await expect(page.getByTestId("toast")).toContainText("Attached in Outlook: photo.txt");
  await subject("Two");
  const all = ["photo.txt: from my phone", "plan.txt: the plan"];
  expect(contents(serverDrafts(fake)[0].attachments)).toEqual(all);
  // Taken out here, it goes there.
  await files.filter({ hasText: "photo.txt" }).getByRole("button").last().click();
  await expect.poll(() => contents(serverDrafts(fake)[0].attachments), { timeout: 10_000 }).toEqual(["plan.txt: the plan"]);
  await page.waitForTimeout(1500); // noted
  await syncBehind(page);
  await expect(files).toHaveCount(1);
});

test("a picture Outlook refers to in another way is still in the text, and sent", async ({ inbox: page, fake }) => {
  const { id } = await fake.control("draft", { subject: "Outlook started this", html: '<div>Hi <img src="cid:pic@host" width="20"></div>', to: ["priya@fabrikam.io"], attachments: [{ name: "pic.png", contentId: "pic@host" }] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  // Open here with the old way of writing it when the new one comes in...
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("compose-body").getByTestId("text-picture")).toHaveCount(1);
  await fake.control("draft-update", { id, subject: "Saved again", html: '<div>Hi <img src="cid:pic%40host" width="20"></div>' });
  await syncBehind(page);
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("End");
  await page.keyboard.type("still here");
  await expect.poll(() => serverDrafts(fake)[0].html, { timeout: 10_000 }).toContain("still here");
  await page.waitForTimeout(1500); // noted
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("composer")).toHaveCount(0);
  // ...and opened with it.
  await fake.control("draft-update", { id, subject: "Saved again", html: '<div>Hi <img src="cid:pic%40host" width="20"></div>' });
  await syncNow(page, fake);
  await expect(draftRows(page)).toContainText("Saved again");
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.html).toContain("cid:pic%40host");
  expect(sent.attachments.map((a: Sent) => a.name)).toEqual(["pic.png"]);
});

test("of two files with one name, a big one too, the one you remove is the one that goes", async ({ inbox: page, fake }) => {
  const big = Buffer.alloc(3 * 1024 * 1024 + 10, 66);
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-subject").fill("Two plans");
  await page.getByTestId("compose-file-input").setInputFiles([text("plan.txt", "small"), text("plan.txt", big)]);
  const sizes = () => serverDrafts(fake)[0]?.attachments.map((a) => a.size).sort((a, b) => a - b);
  await expect.poll(sizes, { timeout: 20_000 }).toEqual([5, big.length]);
  await page.waitForTimeout(1500); // both noted
  await page.getByTestId("compose-attachment").first().getByRole("button").last().click();
  await expect.poll(sizes, { timeout: 15_000 }).toEqual([big.length]);
  // It was there already: it isn't sent up again.
  expect(sentOfKind(fake, "upload")).toHaveLength(1);
});

test("what Outlook attached that can't be shown here stays, and is sent", async ({ inbox: page, fake }) => {
  await fake.control("draft", {
    subject: "Outlook started this", html: '<div>Hi Priya <img src="cid:pic%40host" width="20"></div>', to: ["priya@fabrikam.io"],
    attachments: [{ name: "terms.pdf", text: "terms", inline: true }, { name: "pic.png", contentId: "pic@host" }, { name: "FW: Quote", text: "mail", type: "itemAttachment" }],
  });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  // The file marked as being in the text is listed; the picture is in it.
  await expect(page.getByTestId("compose-attachment")).toHaveCount(1);
  await expect(page.getByTestId("compose-attachment")).toContainText("terms.pdf");
  await expect(page.getByTestId("compose-body").getByTestId("text-picture")).toHaveCount(1);
  await page.getByTestId("compose-subject").fill("Changed here");
  await expect.poll(() => serverDrafts(fake)[0].subject, { timeout: 10_000 }).toBe("Changed here");
  await page.getByTestId("compose-body").click();
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  const sent = sentOfKind(fake, "new")[0];
  expect(sent.attachments.map((a: Sent) => a.name).sort()).toEqual(["FW: Quote", "pic.png", "terms.pdf"]);
  expect(sent.html).toContain("cid:pic%40host");
  expect(sentOfKind(fake, "draft-create")).toHaveLength(0);
});

test("a file swapped before the update that notes which is which is still the one that's sent", async ({ app, inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: "notes.txt", text: "notes" }, { name: "plan.txt", text: "old" }] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await app.browser.close().catch(() => {});
  killTree(app.proc.pid);
  // As the version before left it: swapped here, and Outlook's draft not brought up to date.
  const db = new DatabaseSync(join(app.dataDir, "peetmail.db"));
  db.exec("UPDATE draft_files SET remote_id = ''; UPDATE drafts SET remote_meta = '{}', dirty = 1");
  db.prepare("UPDATE draft_files SET data = ?, size = ? WHERE name = 'plan.txt'").run(Buffer.from("corrected"), 9);
  db.close();
  const again = await launchApp({ fake, dataDir: app.dataDir });
  try {
    await expect.poll(() => contents(serverDrafts(fake)[0].attachments), { timeout: 20_000 }).toEqual(["notes.txt: notes", "plan.txt: corrected"]);
    // The one that was the same wasn't sent up again.
    expect(fake.state.requests.filter((r) => r.method === "POST" && r.path.endsWith("/attachments"))).toHaveLength(1);
  } finally {
    await again.close();
  }
});

test("after the update, a corrected file that never got to Outlook stays, and one replaced in Outlook comes in", async ({ app, inbox: page, fake }) => {
  const draft = (subject: string) => fake.control("draft", { subject, html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: `${subject}.txt`, text: "old" }, { name: "FW: Quote", text: "mail", type: "itemAttachment" }] });
  const { id: here } = await draft("here");
  const { id: there } = await draft("there");
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(2);
  await app.browser.close().catch(() => {});
  killTree(app.proc.pid);
  // As the version before left them, after the migration: both count as brought up to date.
  const file = join(app.dataDir, "peetmail.db");
  let db = new DatabaseSync(file);
  db.exec("UPDATE draft_files SET remote_id = ''; UPDATE drafts SET remote_meta = '{}', dirty = 0, remote_version = '?' || remote_version");
  db.prepare("UPDATE draft_files SET data = ?, size = ? WHERE name = 'here.txt'").run(Buffer.from("corrected"), 9);
  db.close();
  await fake.control("draft-update", { id: there, detach: "there.txt", attach: { name: "there.txt", text: "newer" } });
  const again = await launchApp({ fake, dataDir: app.dataDir });
  try {
    // It goes up by itself, so nothing changed there later can bring the old one back.
    const inOutlook = () => contents(fake.state.drafts.get(here)!.attachments);
    await expect.poll(inOutlook, { timeout: 20_000 }).toEqual(["FW: Quote: mail", "here.txt: corrected"]);
    await again.page.waitForTimeout(1500); // noted
    await fake.control("draft-update", { id: here, html: "<div>Hi again</div>" });
    await syncNow(again.page, fake);
    await goToDrafts(again.page);
    await expect(draftRows(again.page).filter({ hasText: "Hi again" })).toHaveCount(1);
    await draftRows(again.page).filter({ hasText: "here" }).filter({ hasNotText: "there" }).click();
    await again.page.getByTestId("compose-body").click();
    await again.page.keyboard.press("Control+Enter");
    await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
    expect(sentOfKind(fake, "new")[0].id).toBe(here);
    expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(["FW: Quote: mail", "here.txt: corrected"]);
  } finally {
    await again.close();
  }
  db = new DatabaseSync(file);
  expect(db.prepare("SELECT CAST(f.data AS TEXT) AS t FROM drafts d, json_each(d.data, '$.attachments') a JOIN draft_files f ON f.id = json_extract(a.value, '$.id') WHERE f.name = 'there.txt'").all().map((r) => r.t)).toEqual(["newer"]);
  db.close();
});

test("a draft from Outlook whose send lost its answer goes once", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await fake.control("config", { dropSendResponse: 1, failDraftLookup: 1 });
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 10_000 }).toBe(1);
  await page.waitForTimeout(5000);
  expect(sentOfKind(fake, "new")).toHaveLength(1);
  expect(fake.state.drafts.size).toBe(0);
  await expect(page.getByTestId("outbox-pending")).toHaveCount(0);
  await syncNow(page, fake);
  await expect(draftRows(page)).toHaveCount(0);
});

test("a draft from Outlook that has to be sent again goes as it was written here", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await fake.control("config", { refuseSend: 1 });
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  expect(fake.state.config.refuseSend).toBe(0);
  const sent = sentOfKind(fake, "new")[0];
  expect(addresses(sent.to)).toEqual(["priya@fabrikam.io"]);
  expect(sent.html).toContain("Hi Priya");
  // Outlook may have been about to send it after all: the draft was left as it was.
  const asked = fake.state.requests.findIndex((r) => r.path.endsWith("/send"));
  expect(fake.state.requests.slice(asked + 1).filter((r) => /\/messages(\/draft-|$)/.test(r.path) && r.method !== "GET").map((r) => r.path.split("/").at(-1))).toEqual(["send"]);
});

test("a draft from Outlook that goes a while after Outlook reported a failure isn't sent again", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await fake.control("config", { slowSend: 1 });
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
  await expect(page.getByTestId("outbox-pending")).toHaveCount(0);
  await page.waitForTimeout(4000);
  expect(sentOfKind(fake, "new")).toHaveLength(1);
  expect(sentOfKind(fake, "draft-create")).toHaveLength(0);
  expect(fake.state.drafts.size).toBe(0);
});

test("a draft from Outlook that was changed there before it had gone is back in Drafts, not sent", async ({ inbox: page, fake }) => {
  await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
  await syncNow(page, fake);
  await goToDrafts(page);
  await expect(draftRows(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await page.getByTestId("compose-body").click();
  await fake.control("config", { refuseSend: 1, editRefused: "text" });
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("outbox-failed")).toHaveText("1 failed", { timeout: 15_000 });
  await expect(page.getByTestId("outbox-failed")).toHaveAttribute("title", /changed in Outlook/);
  expect(sentOfKind(fake, "new")).toHaveLength(0);
  await expect(draftRows(page)).toHaveCount(1);
  // Yours is saved as a draft of its own; what was written in Outlook is still there, and comes in.
  await expect.poll(() => serverDrafts(fake).map((d) => d.html.replace(/<[^>]+>/g, "")).sort(), { timeout: 10_000 }).toEqual(["Changed in Outlook", "Hi Priya"]);
  await syncNow(page, fake);
  await expect(draftRows(page)).toHaveCount(2);
});

test.describe("undo send", () => {
  test.use({ undoSendSecs: 3 });

  test("a draft taken back from sending is back in Drafts, with the same Outlook copy", async ({ inbox: page, fake }) => {
    await page.keyboard.press("c");
    await page.getByTestId("compose-to").fill("priya@fabrikam.io");
    await page.getByTestId("compose-subject").fill("Wait");
    await expect.poll(() => serverDrafts(fake).length, { timeout: 10_000 }).toBe(1);
    await page.getByTestId("compose-body").click();
    await page.keyboard.press("Control+Enter");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await goToDrafts(page);
    await expect(page.getByTestId("drafts-empty")).toBeVisible(); // being sent
    await page.keyboard.press("z");
    await expect(page.getByTestId("toast")).toContainText("Send undone");
    await page.keyboard.press("Escape");
    await expect(draftRows(page)).toHaveCount(1);
    await syncNow(page, fake);
    await expect(draftRows(page)).toHaveCount(1);
    expect(fake.state.drafts.size).toBe(1);
    expect(sentOfKind(fake, "draft-create")).toHaveLength(1);
  });

  test("a draft from Outlook taken back and sent again still goes through Outlook's copy", async ({ inbox: page, fake }) => {
    const { id } = await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"] });
    await syncNow(page, fake);
    await goToDrafts(page);
    await expect(draftRows(page)).toHaveCount(1);
    await page.keyboard.press("Enter");
    await page.getByTestId("compose-body").click();
    await page.keyboard.press("Control+Enter");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await page.keyboard.press("z");
    await page.getByTestId("compose-subject").fill("Changed my mind");
    await expect.poll(() => serverDrafts(fake)[0].subject, { timeout: 10_000 }).toBe("Changed my mind");
    await page.getByTestId("compose-body").click();
    await page.keyboard.press("Control+Enter");
    await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
    expect(fake.state.requests.some((r) => r.method === "POST" && r.path.endsWith(`/messages/${id}/send`))).toBe(true);
    expect(sentOfKind(fake, "draft-create")).toHaveLength(0);
  });

  test("a file attached in Outlook to a draft that's waiting to go isn't sent unseen", async ({ inbox: page, fake }) => {
    const { id } = await fake.control("draft", { subject: "Outlook started this", html: "<div>Hi Priya</div>", to: ["priya@fabrikam.io"], attachments: [{ name: "plan.txt", text: "the plan" }] });
    await syncNow(page, fake);
    await goToDrafts(page);
    await expect(draftRows(page)).toHaveCount(1);
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("compose-attachment")).toHaveCount(1);
    await page.getByTestId("compose-body").click();
    await page.keyboard.press("Control+Enter");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await fake.control("draft-update", { id, attach: { name: "salaries.txt", text: "private" } });
    await expect(page.getByTestId("outbox-failed")).toHaveText("1 failed", { timeout: 15_000 });
    await expect(page.getByTestId("outbox-failed")).toHaveAttribute("title", /attached to its draft in Outlook/);
    expect(sentOfKind(fake, "new")).toHaveLength(0);
    // Back in Drafts, and there it is.
    await expect(draftRows(page)).toHaveCount(1);
    await expect.poll(async () => {
      await syncNow(page, fake);
      await page.keyboard.press("Enter");
      const n = await page.getByTestId("compose-attachment").count();
      if (n < 2) await page.keyboard.press("Escape");
      return n;
    }, { timeout: 20_000 }).toBe(2);
    await page.getByTestId("compose-body").click();
    await page.keyboard.press("Control+Enter");
    await expect.poll(() => sentOfKind(fake, "new").length, { timeout: 15_000 }).toBe(1);
    expect(contents(sentOfKind(fake, "new")[0].attachments, "content")).toEqual(["plan.txt: the plan", "salaries.txt: private"]);
  });
});
