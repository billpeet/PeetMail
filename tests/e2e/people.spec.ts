// Suggesting people you haven't exchanged mail with: saved contacts, and the organisation's
// directory. The fake directory is the Teams one (fake-chat.ts): Jo O'Brien and Kim Lind.
import { test, expect, closed, openSettings, showCalendarPane, showSettingsPage, snap } from "./fixtures";
import type { Page } from "@playwright/test";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";

const person = (page: Page, address: string) => page.getByTestId("person").and(page.locator(`[data-address="${address}"]`));
const access = (page: Page, email: string) => page.locator(`[data-testid=people-access][data-email="${email}"]`);

/** A new message, with `text` typed as who it's to. */
async function writeTo(page: Page, text: string) {
  await page.keyboard.press("c");
  const to = page.getByTestId("compose-to");
  await expect(to).toBeFocused();
  await to.pressSequentially(text);
  return to;
}

test("a name nobody in your mail has: allow it once, and contacts and your organisation are suggested", async ({ inbox: page, fake }, testInfo) => {
  const looked = () => fake.state.requests.filter((r) => /^\/v1\.0\/(me\/contacts|users)$/.test(r.path));
  const to = await writeTo(page, "jo o'b");
  const prompt = page.getByTestId("people-permission");
  await expect(prompt).toContainText("Nobody by that name in your mail");
  await snap(page, testInfo, "people-permission");
  expect(looked()).toEqual([]); // nothing is looked up before it's allowed
  const signIns = fake.state.authorizations.length;
  await page.getByTestId("people-allow").click();

  // The name you typed is looked for again by itself.
  await expect(person(page, "jo@contoso.com")).toHaveAttribute("data-source", "directory", { timeout: 15_000 });
  await expect(prompt).toHaveCount(0);
  await snap(page, testInfo, "people-directory");
  const auth = fake.state.authorizations[signIns];
  expect(auth.login_hint).toBe("boris@peetmail.test");
  expect(auth.scope.split(" ")).toEqual(expect.arrayContaining(["Mail.ReadWrite", "Contacts.Read", "User.ReadBasic.All"]));
  await to.press("Enter");
  await expect(to).toHaveValue("jo@contoso.com, ");

  // From the second page of the contacts, beside the directory's Lind.
  await to.pressSequentially("lind");
  await expect(person(page, "theo@home.example")).toHaveAttribute("data-source", "contacts");
  await expect(person(page, "kim@fabrikam.io")).toHaveAttribute("data-source", "directory");
  await expect(page.getByTestId("person").first()).toHaveAttribute("data-address", "theo@home.example");
  await to.press("ArrowDown");
  await to.press("Tab");
  await expect(to).toHaveValue("jo@contoso.com, kim@fabrikam.io, ");
  await page.getByTestId("compose-subject").fill("Hello");
  await page.getByTestId("compose-body").fill("First time writing");
  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await expect.poll(() => fake.state.sent.find((s: any) => s.kind === "new")?.to.map((r: any) => r.emailAddress.address), { timeout: 10_000 }).toEqual(["jo@contoso.com", "kim@fabrikam.io"]);

  // Contacts are kept here, so they come up without a connection.
  fake.state.config.offline = true;
  await writeTo(page, "olive");
  await expect(person(page, "olive@marshdental.example")).toContainText("Dr Olive Marsh");
  await expect(prompt).toHaveCount(0);
});

test("guests are suggested from the directory too, and Esc closes the list before the editor", async ({ inbox: page }) => {
  await openSettings(page, "mail");
  const mine = access(page, "boris@peetmail.test");
  await expect(mine.getByTestId("people-access-status")).toHaveText("Suggests people from your mail only");
  await mine.getByTestId("people-access-allow").click();
  await expect(mine.getByTestId("people-access-status")).toHaveText("Suggests your contacts and your organisation", { timeout: 15_000 });
  await expect(mine.getByTestId("people-access-allow")).toHaveCount(0);
  await page.keyboard.press("Escape");

  await showCalendarPane(page);
  const lunch = page.locator('[data-testid=cal-event][data-remote-id="evt-lunch"]');
  await lunch.scrollIntoViewIfNeeded();
  await lunch.click();
  await expect(page.getByTestId("event-details")).toBeVisible();
  await page.keyboard.press("e");
  await expect(page.getByTestId("editor-loading")).toHaveCount(0);
  const guests = page.getByTestId("editor-attendee-input");
  await guests.click();
  await guests.pressSequentially("kim l");
  await expect(person(page, "kim@fabrikam.io")).toBeVisible();
  await guests.press("Escape");
  await expect(page.getByTestId("person")).toHaveCount(0);
  await expect(page.getByTestId("event-editor")).toBeVisible();
  await guests.pressSequentially("i");
  await expect(person(page, "kim@fabrikam.io")).toBeVisible();
  await guests.press("Enter");
  await expect(page.locator('[data-testid=editor-attendee][data-address="kim@fabrikam.io"]')).toContainText("Kim Lind");
});

test("an organisation that wants an admin's approval is told so; Not now stops the offer, but not in Settings", async ({ inbox: page, fake }) => {
  fake.state.config.denyScopes = ["User.ReadBasic.All"];
  const to = await writeTo(page, "zebedee");
  await page.getByTestId("people-allow").click();
  await expect(page.getByTestId("people-error")).toHaveText("Your organisation needs an admin to approve this.", { timeout: 15_000 });
  await page.getByTestId("people-not-now").click();
  await expect(page.getByTestId("people-permission")).toHaveCount(0);
  await to.pressSequentially("x");
  await page.waitForTimeout(800);
  await expect(page.getByTestId("people-permission")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await closed(page, "composer");
  await openSettings(page, "mail");
  await expect(access(page, "boris@peetmail.test").getByTestId("people-access-allow")).toBeVisible();
});

test("a personal account is asked for its contacts only: it has no organisation", async ({ inbox: page, fake }) => {
  fake.state.config.personal = true;
  await openSettings(page, "mail");
  const signIns = fake.state.authorizations.length;
  const mine = access(page, "boris@peetmail.test");
  await mine.getByTestId("people-access-allow").click();
  await expect(mine.getByTestId("people-access-status")).toHaveText("Suggests your contacts", { timeout: 15_000 });
  expect(fake.state.authorizations[signIns].scope).toContain("Contacts.Read");
  expect(fake.state.authorizations[signIns].scope).not.toContain("User.ReadBasic.All");
});

test.describe("from Gmail", () => {
  test.use({ withGmail: true });

  test("Google contacts, and the people Gmail noted down, are suggested; a permission left unticked is said", async ({ inbox: page, gmail }, testInfo) => {
    await openSettings(page, "apps");
    await page.getByTestId("google-client-id").fill(GOOGLE_CLIENT_ID);
    await page.getByTestId("google-client-secret").fill(GOOGLE_CLIENT_SECRET);
    await page.getByTestId("google-client-save").click();
    await showSettingsPage(page, "accounts");
    await page.getByTestId("account-add-google").click();
    await expect(page.locator(`[data-testid=account-row][data-email="${GMAIL_ACCOUNT.email}"]`)).toBeVisible({ timeout: 15_000 });
    await showSettingsPage(page, "mail");
    const mine = access(page, GMAIL_ACCOUNT.email);
    gmail.state.config.unticked = ["contacts.readonly"];
    await mine.getByTestId("people-access-allow").click();
    await expect(mine.getByTestId("people-access-error")).toContainText("The permission wasn't given", { timeout: 15_000 });
    gmail.state.config.unticked = [];
    await mine.getByTestId("people-access-allow").click();
    await expect(mine.getByTestId("people-access-status")).toHaveText("Suggests your contacts", { timeout: 15_000 });
    await snap(page, testInfo, "people-settings");
    expect(gmail.state.scopes.map((s) => s.split("/").pop())).toEqual(expect.arrayContaining(["gmail.modify", "calendar.events", "contacts.readonly", "contacts.other.readonly"]));
    expect(gmail.state.scopes.join(" ")).not.toContain("directory");
    await page.keyboard.press("Escape");

    const to = await writeTo(page, "uncle");
    await expect(person(page, "vic@home.example")).toHaveAttribute("data-source", "contacts");
    await to.fill("plumb");
    await expect(person(page, "plumber@pipes.example")).toBeVisible();
  });
});
