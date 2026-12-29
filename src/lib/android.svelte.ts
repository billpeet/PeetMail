// Android's own parts (docs/ANDROID.md Stage 4): what "Share → PeetMail" puts in a message,
// and the notification permission. How shares and taps arrive is in handoff.svelte.ts.
import { api, type CheckMail, type NotificationPermission, type Shared } from "./api.js";
import { mail } from "./mail.svelte.js";
import { platform } from "./platform.js";

/** What a share puts in a new message. A shared link's page title arrives as the subject;
 *  some apps send the title in the text as well, which isn't repeated. */
export function composeFromShare(s: Shared): { subject: string; body: string } {
  const subject = s.subject?.trim() ?? "";
  let body = s.text?.trim() ?? "";
  if (subject && body.startsWith(subject)) body = body.slice(subject.length).trim();
  return { subject, body };
}

/** When event reminders come (Settings). Closed on Android, they come with the mail checks,
 *  before the event rather than after: up to one check early. */
export function reminderHint(desktop: boolean, checkMail: CheckMail): string {
  const when = desktop
    ? "At the time set on each event, even while you're using PeetMail."
    : checkMail === "open"
      ? "At the time set on each event, but only while PeetMail is open."
      : `At the time set on each event, or up to ${checkMail === "60" ? "an hour" : "15 minutes"} early while PeetMail is closed.`;
  return `${when} Turn off if another calendar app reminds you here.`;
}

export const android = $state({ notifications: "granted" as NotificationPermission });

const ASKED_KEY = "peetmail.notificationsAsked";

/** Asks for the notification permission the first time it matters: notifications on, and an
 *  account signed in (not at first launch, before PeetMail has anything to say). */
export async function checkNotifications(ask: boolean) {
  if (platform !== "android") return;
  try {
    android.notifications = await api.notificationPermission(ask);
  } catch {
    // Not worth a toast; Settings shows the state when it's known.
  }
}

/** Asks once, ever, when notifications are wanted (an account and notifications on). */
async function askOnce() {
  let asked = false;
  try {
    asked = localStorage.getItem(ASKED_KEY) === "1";
  } catch {}
  const prefs = mail.boot?.preferences;
  const wanted = mail.accounts.length > 0 && ((prefs?.notify ?? "focused") !== "off" || (prefs?.eventReminders ?? true));
  await checkNotifications(wanted && !asked);
  if (wanted && !asked) {
    try {
      localStorage.setItem(ASKED_KEY, "1");
    } catch {}
  }
}

/** Watches for the moment to ask about notifications; returns the cleanup. Does nothing off Android. */
export function startAndroid(): () => void {
  if (platform !== "android") return () => {};
  return $effect.root(() => {
    // Signing in the first account is when notifications start to matter.
    $effect(() => {
      if (mail.accounts.length) askOnce();
    });
  });
}
