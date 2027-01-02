// Agents on this PC reading mail and chats through `peetmail-cli` (docs/AGENT-ACCESS.md). The
// operations themselves are tested in src-tauri/src/agent/tests.rs: here it's the real program
// and the real pipe.
import { existsSync } from "node:fs";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { letAgentsIn, test, expect, openSettings, row, selectWithKeys, snap, waitForQuiet, waitForSyncIdle } from "./fixtures";
import { chatRequests, closeWindow, connected } from "./chatWindow";
import { agentCli, connect, waitForCdp, waitForFreeProfile } from "../harness/app.ts";
import { WORK_ACCOUNT } from "../harness/fake-pair.ts";

test("it's off unless it was turned on", async ({ app }) => {
  const { status, answer } = await agentCli(app, "accounts");
  expect([status, answer.error.code]).toEqual([1, "off"]);
  expect(await readdir(app.dataDir)).not.toContain("agents.json");
});

const box = (page: Page, id: string) => page.locator(`[data-testid=agents-account][data-id="${id}"]`);

test("Settings lets agents in, only where a box is ticked, and shuts them out again", async ({ inbox: page, app }, testInfo) => {
  const copy = join(app.dataDir, "bin", "peetmail-cli.exe");
  await openSettings(page, "agents");
  await expect(page.getByTestId("agents-on")).not.toBeChecked();
  await expect(page.getByTestId("agents-account")).toHaveCount(0);
  await page.getByTestId("agents-on").check();
  await expect(page.getByTestId("agents")).toHaveAttribute("data-on", "true");
  // Nothing is ticked yet.
  await expect(box(page, "mail:1")).not.toBeChecked();
  let { answer } = await agentCli(app, "accounts");
  expect([answer.mail, answer.chat]).toEqual([[], []]);
  expect(answer.note).toContain("Settings → Agents");

  await box(page, "mail:1").check();
  await expect.poll(async () => (await agentCli(app, "accounts")).answer.mail.length).toBe(1);
  await snap(page, testInfo, "settings-agents");

  // The copy it's told to use, and it's the same program.
  expect(existsSync(copy)).toBe(true);
  await expect(page.getByTestId("agents-program")).toContainText(copy);
  ({ answer } = await agentCli({ env: app.env, cli: copy }, "accounts"));
  expect(answer.mail[0].address).toBe("boris@peetmail.test");

  // It's still so after a restart of the page, and Help is a click away.
  await page.getByTestId("agents-help").click();
  await expect(page.getByTestId("help")).toContainText("Mail can try to trick an agent");
  await page.keyboard.press("Escape");
  await openSettings(page, "agents");
  await expect(box(page, "mail:1")).toBeChecked();

  await box(page, "mail:1").uncheck();
  await expect.poll(async () => (await agentCli(app, "accounts")).answer.mail.length).toBe(0);
  await page.getByTestId("agents-on").uncheck();
  await expect(page.getByTestId("agents")).toHaveAttribute("data-on", "false");
  expect((await agentCli(app, "accounts")).answer.error.code).toBe("off");
  expect(existsSync(copy)).toBe(false);
});

test("somebody else's peetmail-cli is left alone, and Settings says so", async ({ inbox: page, app }) => {
  const copy = join(app.dataDir, "bin", "peetmail-cli.exe");
  await mkdir(join(app.dataDir, "bin"));
  await writeFile(copy, "theirs");
  await openSettings(page, "agents");
  await page.getByTestId("agents-on").check();
  await expect(page.getByTestId("agents-program")).toContainText("Another peetmail-cli is in the way");
  // They're let in all the same, as it says.
  expect((await agentCli(app, "accounts")).answer.mail).toEqual([]);
  await page.getByTestId("agents-on").uncheck();
  await expect(page.getByTestId("agents")).toHaveAttribute("data-on", "false");
  expect(await readFile(copy, "utf8")).toBe("theirs");
});

test("an agent sorts mail once that's on too, and what it did is undone from the toast and from Settings", async ({ inbox: page, app, fake }, testInfo) => {
  await letAgentsIn(page, "mail:1");
  const ask = async (...args: string[]) => (await agentCli(app, ...args)).answer;
  const { conversations } = await ask("search", "", "--in", "inbox", "--limit", "3");
  const [first, second, third] = conversations as { newest: string; subject: string }[];
  const inInbox = async (newest: string) => ((await ask("search", "", "--in", "inbox", "--limit", "5")).conversations as { newest: string }[]).some((c) => c.newest === newest);
  // Reading is all that was turned on.
  expect((await ask("archive", first.newest)).error.code).toBe("read_only");
  await openSettings(page, "agents");
  await page.getByTestId("agents-changes").check();
  await expect(page.getByTestId("agents-changes")).toBeEnabled();
  await page.keyboard.press("Escape");

  await ask("flag", third.newest);
  await expect(page.getByTestId("toast")).toContainText("Agent: flagged");
  const did = await ask("archive", first.newest, second.newest);
  expect(did).toMatchObject({ did: "Archived 2 conversations", changed: 2 });
  await expect(page.getByTestId("toast")).toContainText("Agent: archived 2 conversations");
  expect(await inInbox(first.newest)).toBe(false);

  // `z` is for what you did, and that's nothing.
  await page.keyboard.press("z");
  await expect(page.getByTestId("toast")).toContainText("Nothing to undo");
  expect(await inInbox(first.newest)).toBe(false);

  await openSettings(page, "agents");
  const steps = page.getByTestId("agents-steps");
  await expect(steps).toContainText("Archived 2 conversations");
  await expect(steps).toContainText(first.subject);
  await steps.scrollIntoViewIfNeeded();
  await snap(page, testInfo, "settings-agents-steps");
  await steps.getByTestId("agents-step-undo").first().click();
  await expect(steps.getByTestId("agents-step-undone")).toHaveCount(1);
  expect([await inInbox(first.newest), await inInbox(second.newest)]).toEqual([true, true]);
  expect((await ask("undo", did.step)).note).toContain("undone before");
  await page.keyboard.press("Escape");

  // A reply, which is in Drafts to look over. While you write in it, it's yours.
  const weekend = (await ask("search", "Weekend plans", "--in", "inbox")).conversations[0];
  const wrote = await ask("draft-reply", weekend.newest, "--text", "Tuesday works.\n\nSee you then");
  expect(wrote.draft.text).toContain("Tuesday works.\n\nSee you then");
  await expect(page.getByTestId("toast")).toContainText("Agent: wrote a reply");
  const { draft, version } = wrote.draft;
  const shorter = (await ask("draft-edit", draft, "--version", String(version), "--text", "Tuesday works.")).draft;
  expect(shorter.text).not.toContain("See you");
  expect((await ask("draft-edit", draft, "--version", String(version), "--text", "Late")).error.code).toBe("changed");
  await expect(row(page, "conv-plain").getByTestId("thread-draft-badge")).toBeVisible();
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("Enter");
  const composer = page.getByTestId("composer");
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", /^Tuesday works\./);
  await page.keyboard.press("r");
  await expect(page.getByTestId("compose-body")).toBeFocused();
  const late = ["draft-edit", draft, "--version", String(shorter.version), "--text", "Late"];
  await expect.poll(async () => (await ask(...late)).error?.message).toContain("writing in that draft");
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", /^Tuesday works\./);
  // You leave it, and it still shows. Once it's discarded it doesn't.
  await page.keyboard.press("Escape");
  expect((await ask("draft-delete", draft, "--version", String(shorter.version))).did).toBe("Discarded a draft");
  await expect(composer).toHaveCount(0);
  expect((await ask("drafts")).drafts.map((d: { draft: string }) => d.draft)).not.toContain(draft);
  await page.keyboard.press("Escape");

  // From the toast, and then the server has it as it was.
  await ask("trash", second.newest);
  await page.getByTestId("toast-undo-step").click();
  await expect(page.getByTestId("toast")).toContainText("Undid: deleted");
  expect(await inInbox(second.newest)).toBe(true);
  await waitForSyncIdle(page);
  await waitForQuiet(fake);
  expect(await inInbox(second.newest)).toBe(true);
});

test.describe("with a second account", () => {
  // Which isn't ticked.
  test.use({ secondAccount: true });

  test("an agent reads the mail and chats of a ticked account, and nobody notices", async ({ inbox: page, app, fake, pair }) => {
    const w = await connected(app);
    await closeWindow(w, app);
    await letAgentsIn(page, "mail:1", "teams:1");
    pair.signInAs("b");
    await openSettings(page, "accounts");
    await page.getByTestId("account-add").click();
    await expect(page.locator(`[data-testid=account-row][data-email="${WORK_ACCOUNT.mail}"]`)).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    await waitForSyncIdle(page);
    await expect(row(page, "work-conv-contract")).toBeVisible({ timeout: 15_000 });
    await waitForQuiet(fake);
    const before = fake.state.requests.length;

    const ask = async (...args: string[]) => {
      const { status, answer } = await agentCli(app, ...args);
      expect(status, JSON.stringify(answer)).toBe(0);
      expect(JSON.stringify(answer)).not.toContain("work.example");
      return answer;
    };
    const accounts = await ask("accounts");
    expect(accounts.mail).toMatchObject([{ account: "mail:1", address: "boris@peetmail.test", signedIn: true }]);
    expect(accounts.chat).toMatchObject([{ account: "teams:1", live: false }]);

    const found = await ask("search", "-from:nobody is:unread", "--in", "inbox", "--limit", "3");
    expect(found.conversations).toHaveLength(3);
    expect(found.next).toBeTruthy();
    const thread = await ask("thread", found.conversations[0].message);
    expect(thread.messages.at(-1).text.length).toBeGreaterThan(0);
    expect((await ask("search", "Contract renewal")).conversations).toEqual([]);

    const { chats } = await ask("chats", "sam carter");
    const chat = await ask("chat", chats[0].chat);
    expect(chat.messages.at(-1).text).toContain("Can you look before lunch? 🙂");
    expect((await ask("chat-search", "signage quote")).messages[0].chat).toBe(chats[0].chat);

    // Nothing was marked read, here or on a server, and Teams wasn't asked anything.
    expect((await ask("search", "is:unread", "--in", "inbox", "--limit", "3")).conversations).toEqual(found.conversations);
    expect((await ask("chats", "sam carter")).chats[0].unread).toBe(true);
    expect(fake.requestsSince(before).filter((r) => r.method !== "GET")).toEqual([]);
    expect(chatRequests(fake, before)).toEqual([]);

    const nobody = await agentCli(app, "thread", "msg:99999");
    expect([nobody.status, nobody.answer.error.code]).toEqual([1, "not_found"]);
    const senseless = await agentCli(app, "delete-everything");
    expect([senseless.status, senseless.answer.error.code]).toEqual([2, "usage"]);
    const logs = join(app.dataDir, "logs");
    const log = (await Promise.all((await readdir(logs)).map((f) => readFile(join(logs, f), "utf8")))).join("");
    expect(log).toContain("agents: chat-search ok");
    expect(log).not.toContain("signage");
  });

  test("PeetMail is started when it isn't running, and stays", async ({ app, inbox }) => {
    await letAgentsIn(inbox, "mail:1");
    await app.kill();
    await waitForFreeProfile(app.dataDir);
    const { status, answer } = await agentCli(app, "accounts");
    expect(status, JSON.stringify(answer)).toBe(0);
    expect(answer.mail[0].address).toBe("boris@peetmail.test");

    await waitForCdp(app.cdpPort);
    const { browser, page } = await connect(app.cdpPort);
    await expect(page.getByTestId("inbox")).toBeVisible({ timeout: 15_000 });
    expect((await agentCli(app, "accounts")).status).toBe(0);
    // It isn't this test's process, so it has to be told to go.
    await page.evaluate(() => void (window as any).__TAURI_INTERNALS__.invoke("quit_app"));
    await browser.close().catch(() => {});
    await waitForFreeProfile(app.dataDir);
  });
});
