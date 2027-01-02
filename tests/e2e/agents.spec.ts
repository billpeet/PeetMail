// Agents on this PC reading mail and chats through `peetmail-cli` (docs/AGENT-ACCESS.md). The
// operations themselves are tested in src-tauri/src/agent/tests.rs: here it's the real program
// and the real pipe.
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { test, expect, openSettings, row, waitForQuiet, waitForSyncIdle } from "./fixtures";
import { chatRequests, closeWindow, connected } from "./chatWindow";
import { agentCli, connect, waitForCdp, waitForFreeProfile } from "../harness/app.ts";
import { WORK_ACCOUNT } from "../harness/fake-pair.ts";

test("it's off unless it was turned on", async ({ app }) => {
  const { status, answer } = await agentCli(app, "accounts");
  expect([status, answer.error.code]).toEqual([1, "off"]);
  expect(await readdir(app.dataDir)).not.toContain("agents.json");
});

test.describe("turned on", () => {
  // The second account isn't ticked.
  test.use({ secondAccount: true, appEnv: { PEETMAIL_AGENTS: "mail:1,teams:1" } });

  test("an agent reads the mail and chats of a ticked account, and nobody notices", async ({ inbox: page, app, fake, pair }) => {
    const w = await connected(app);
    await closeWindow(w, app);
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

  test("PeetMail is started when it isn't running, and stays", async ({ app, inbox: _ }) => {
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
