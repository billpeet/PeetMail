// An agent asks to send an email, and you decide on the card (docs/AGENT-ACCESS.md, Approvals).
// What's on the servers is looked at here. The rules are in src-tauri/src/agent/requests_tests.rs.
import type { Page } from "@playwright/test";
import { closed, letAgentsWrite, openSettings, row, showSettingsPage, snap, test, expect, waitForSyncIdle } from "./fixtures";
import { closeWindow, openWindow } from "./chatWindow";
import { agentCli } from "../harness/app.ts";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET, leaves, parseMime } from "../harness/fake-gmail.ts";

type Draft = { draft: string; version: number; subject: string };
type Fixtures = Parameters<Parameters<typeof test>[2]>[0];
/** What the fake Graph was asked to send, in a call or as a draft. */
const wentOut = (fake: Fixtures["fake"]) => fake.state.sent.filter((s) => ["new", "reply", "replyAll", "forward"].includes(s.kind));
const addresses = (list: { emailAddress: { address: string } }[]) => list.map((r) => r.emailAddress.address);

function agent(app: Fixtures["app"]) {
  const ask = async (...args: string[]) => (await agentCli(app, ...args)).answer;
  return {
    ask,
    /** Asks for it to be sent, and waits for the answer while the test goes on. */
    send: (d: Draft) => ask("send", d.draft, "--version", String(d.version)),
    newest: async (query: string) => (await ask("search", query, "--in", "inbox")).conversations[0].newest as string,
  };
}

const bar = (page: Page) => page.getByTestId("agent-requests");
async function look(page: Page) {
  await expect(bar(page)).toBeVisible();
  await bar(page).getByTestId("agent-requests-open").click();
  await expect(page.getByTestId("request-page")).toHaveAttribute("data-loaded", "true");
}

test("an email goes once you approve it, as the card shows it", async ({ inbox: page, app, fake }, testInfo) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send } = agent(app);
  const { draft } = await ask("draft-new", "--account", "mail:1", "--to", "kim@friends.example", "--bcc", "eve@friends.example", "--subject", "Lunch", "--text", "Tuesday?\n\nSee https://menu.example");
  const answer = send(draft);
  await look(page);
  await expect(page.getByTestId("request-to")).toContainText("kim@friends.example");
  await expect(page.getByTestId("request-bcc")).toContainText("eve@friends.example");
  await expect(page.getByTestId("request-text")).toContainText("Tuesday?");
  await expect(page.getByTestId("request-new")).toHaveCount(2);
  await snap(page, testInfo, "agent-request");
  expect(wentOut(fake)).toEqual([]);
  await page.keyboard.press("Control+Enter");
  const { request, state } = await answer;
  expect(state).toBe("approved");
  await expect(page.getByTestId("agent-request")).toHaveCount(0);
  await expect(bar(page)).toHaveCount(0);
  await expect.poll(async () => (await ask("request", request)).delivery, { timeout: 15_000 }).toBe("sent");
  const [sent] = wentOut(fake);
  expect([sent.subject, addresses(sent.to), addresses(sent.bcc)]).toEqual(["Lunch", ["kim@friends.example"], ["eve@friends.example"]]);
  expect(sent.html).toContain("Tuesday?");
  expect(wentOut(fake)).toHaveLength(1);
  expect((await ask("drafts")).drafts).toEqual([]);
});

test("the card never opens by itself: Ctrl+Enter in the composer sends what's in the composer", async ({ inbox: page, app, fake }) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send } = agent(app);
  const { draft } = await ask("draft-new", "--account", "mail:1", "--to", "kim@friends.example", "--subject", "From the agent", "--text", "Hi");
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("sam@friends.example");
  await page.getByTestId("compose-subject").fill("From me");
  await page.getByTestId("compose-body").fill("Hello");
  const answer = send(draft);
  await expect(bar(page)).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => wentOut(fake).map((s) => s.subject), { timeout: 15_000 }).toEqual(["From me"]);
  await expect(bar(page)).toBeVisible();

  // With a key, and the keys on the card. It's still a draft.
  await page.keyboard.press("g");
  await page.keyboard.press("r");
  await expect(page.getByTestId("request-subject")).toHaveText("From the agent");
  await page.keyboard.press("Escape");
  await expect(bar(page)).toBeVisible();
  await look(page);
  await page.keyboard.press("x");
  expect((await answer).state).toBe("declined");
  await expect(page.getByTestId("toast")).toContainText("still in your Drafts");
  expect((await ask("drafts")).drafts.map((d: Draft) => d.draft)).toEqual([draft.draft]);
  expect(wentOut(fake)).toHaveLength(1);
});

test("one that changes while you look has to be seen again, and editing takes it over", async ({ inbox: page, app, fake }) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send } = agent(app);
  const { draft } = await ask("draft-new", "--account", "mail:1", "--to", "kim@friends.example", "--subject", "Lunch", "--text", "Tuesday?");
  const answer = send(draft);
  await look(page);
  await ask("draft-edit", draft.draft, "--version", String(draft.version), "--to", "eve@friends.example", "--text", "Wednesday?");
  await expect(page.getByTestId("request-problem")).toContainText("has changed");
  await expect(page.getByTestId("request-to")).toContainText("kim@friends.example");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("request-send")).toBeDisabled();
  await page.getByTestId("request-again").click();
  await expect(page.getByTestId("request-to")).toContainText("eve@friends.example");
  await expect(page.getByTestId("request-send")).toBeEnabled();
  await page.keyboard.press("e");
  expect((await answer).state).toBe("taken_over");
  await expect(page.getByTestId("compose-to")).toHaveValue(/eve@friends\.example/);
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", /^Wednesday\?/);
  expect(wentOut(fake)).toEqual([]);
});

test("unticking the account takes it off the bar, and nobody is asked", async ({ inbox: page, app, fake }) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send } = agent(app);
  const { draft } = await ask("draft-new", "--account", "mail:1", "--to", "kim@friends.example", "--subject", "Lunch", "--text", "Tuesday?");
  const answer = send(draft);
  await expect(bar(page)).toBeVisible();
  await openSettings(page, "agents");
  await page.locator(`[data-testid=agents-account][data-id="mail:1"]`).uncheck();
  expect((await answer).state).toBe("withdrawn");
  await page.keyboard.press("Escape");
  await expect(bar(page)).toHaveCount(0);
  expect(wentOut(fake)).toEqual([]);
});

test("a reply goes to who the card said, under its own subject", async ({ inbox: page, app, fake }, testInfo) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send, newest } = agent(app);
  const wrote = (await ask("draft-reply", await newest("Weekend plans"), "--text", "Tuesday works.")).draft;
  const { draft } = await ask("draft-edit", wrote.draft, "--version", String(wrote.version), "--cc", "kim@friends.example", "--subject", "Tuesday");
  const answer = send(draft);
  await look(page);
  await expect(page.getByTestId("request-original")).toContainText("Weekend plans");
  await expect(page.getByTestId("request-cc").getByTestId("request-added")).toBeVisible();
  const to = (await page.getByTestId("request-to").textContent())!;
  await snap(page, testInfo, "agent-request-reply");
  await page.keyboard.press("Control+Enter");
  expect((await answer).state).toBe("approved");
  await expect.poll(() => wentOut(fake).length, { timeout: 15_000 }).toBe(1);
  const [sent] = wentOut(fake);
  // Outlook would have called it "RE: Weekend plans".
  expect([sent.kind, sent.subject, addresses(sent.cc)]).toEqual(["reply", "Tuesday", ["kim@friends.example"]]);
  expect(addresses(sent.to)).toHaveLength(1);
  expect(to).toContain(addresses(sent.to)[0]);
});

test("a forward shows the files that go along, and doesn't go with others", async ({ inbox: page, app, fake }, testInfo) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send, newest } = agent(app);
  // Found once: after the first has gone, the newest of the conversation is that one.
  const plan = await newest("Q4 plan attached");
  const forward = async () => (await ask("draft-forward", plan, "--to", "kim@friends.example", "--text", "FYI")).draft as Draft;
  const first = send(await forward());
  await look(page);
  const files = page.getByTestId("request-files");
  await expect(files).toContainText("Q4 plan.pdf");
  await expect(files).toContainText("chart.png");
  await expect(page.getByTestId("request-original")).toContainText("Chart below");
  await snap(page, testInfo, "agent-request-forward");
  await page.keyboard.press("Control+Enter");
  await first;
  await expect.poll(() => wentOut(fake).length, { timeout: 15_000 }).toBe(1);
  expect(wentOut(fake)[0].attachments.map((a: { name: string }) => a.name).sort()).toEqual(["Q4 plan.pdf", "chart.png"]);

  // Something else is on it by the time it goes.
  const second = send(await forward());
  await look(page);
  const original = fake.state.messages.get("msg-attach")!;
  original.attachments = [...original.attachments!, { ...original.attachments![1], id: "att-more", name: "salaries.xlsx" }];
  await page.keyboard.press("Control+Enter");
  const { request } = await second;
  await expect.poll(async () => (await ask("request", request)).delivery, { timeout: 15_000 }).toBe("failed");
  expect((await ask("request", request)).problem).toContain("isn't what you approved");
  expect(wentOut(fake)).toHaveLength(1);
  expect(fake.state.drafts.size).toBeLessThanOrEqual(1); // the draft itself, if it has gone up
  expect((await ask("drafts")).drafts).toHaveLength(1);
});

test("only the main window can approve", async ({ inbox: page, app, fake }) => {
  await letAgentsWrite(page, "mail:1");
  const { ask, send } = agent(app);
  const { draft } = await ask("draft-new", "--account", "mail:1", "--to", "kim@friends.example", "--subject", "Lunch", "--text", "Tuesday?");
  const answer = send(draft);
  await look(page);
  const { id, token } = await page.evaluate(async () => {
    const invoke = (window as any).__TAURI_INTERNALS__.invoke;
    const [{ id }] = await invoke("agent_requests");
    return invoke("agent_request", { id });
  });
  await page.keyboard.press("Escape");
  const chat = await openWindow(app);
  const refused = await chat.evaluate((a) => (window as any).__TAURI_INTERNALS__.invoke("approve_agent_request", a).catch(String), { id, token });
  expect(refused).toContain("main window");
  await closeWindow(chat, app);
  await expect(bar(page)).toBeVisible();
  await look(page);
  await page.keyboard.press("x");
  await answer;
  expect(wentOut(fake)).toEqual([]);
});

test.describe("from Gmail", () => {
  test.use({ withGmail: true });

  test("a reply and a forward go as the card shows them", async ({ inbox: page, app, gmail }) => {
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
    await letAgentsWrite(page, "mail:2");
    const { ask, send } = agent(app);
    const sent = () => gmail.state.sent.filter((s) => s.kind === "send").map((s) => ({ threadId: s.threadId, mime: parseMime(s.raw) }));
    const messages = (await ask("search", "has:attachment", "--account", "mail:2")).conversations as { newest: string }[];
    const { newest } = messages[0];

    // Only in Cc: Gmail's reply would have had the sender put in To.
    const reply = (await ask("draft-reply", newest, "--text", "Yes")).draft as Draft;
    const { draft } = await ask("draft-edit", reply.draft, "--version", String(reply.version), "--to", "", "--cc", "kim@friends.example");
    const first = send(draft);
    await look(page);
    await expect(page.getByTestId("request-to")).toHaveCount(0);
    const subject = await page.getByTestId("request-subject").textContent();
    await page.keyboard.press("Control+Enter");
    expect((await first).state).toBe("approved");
    await expect.poll(() => sent().length, { timeout: 15_000 }).toBe(1);
    const { mime, threadId } = sent()[0];
    expect([mime.headers["to"], mime.headers["cc"], mime.headers["subject"]]).toEqual([undefined, "kim@friends.example", subject]);
    expect(threadId).toBeTruthy();

    const forward = send((await ask("draft-forward", newest, "--to", "kim@friends.example", "--text", "FYI")).draft);
    await look(page);
    const shown = (await page.getByTestId("request-files").textContent())!;
    await page.keyboard.press("Control+Enter");
    await forward;
    await expect.poll(() => sent().length, { timeout: 15_000 }).toBe(2);
    const files = leaves(sent()[1].mime).map((l) => l.headers["content-disposition"]?.match(/^attachment; filename="([^"]+)"/)?.[1]).filter((n) => !!n);
    expect(files.length).toBeGreaterThan(0);
    for (const name of files) expect(shown).toContain(name);
  });
});
