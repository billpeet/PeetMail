// What reaches PeetMail from outside: an email link (it's the default mail app), a clicked
// notification, and on Android "Share → PeetMail". Rust (handoff.rs) or PeetPlugin.kt keeps
// what arrives until the page asks (`api.takePending`), and says when there's something.
import { untrack } from "svelte";
import { composeFromShare } from "./android.svelte.js";
import { api, onHandoff, type Pending } from "./api.js";
import { calendar } from "./calendar.svelte.js";
import { mail } from "./mail.svelte.js";
import { platform } from "./platform.js";

/** Arrived, but not shown yet, oldest first. */
let waiting = $state.raw<Pending[]>([]);

/** Now's a good moment: started up, and no event being edited (its changes would be lost).
 *  An email link also waits for the first sign-in, since there's nothing to send from before. */
function ready(p: Pending): boolean {
  return !!mail.boot && mail.overlay !== "editevent" && (!p.mailto.length || !!mail.account);
}

/** Shows it. Returns what's left for later, if an event was opened for editing meanwhile. */
async function handle(p: Pending): Promise<Pending | null> {
  if (p.shared) {
    if (!mail.account) {
      if (p.shared.files.length) api.removeDraftFiles(p.shared.files.map((f) => f.id)).catch(() => {});
      mail.showToast({ text: "Sign in first, then share to PeetMail again.", error: true });
    } else {
      const { subject, body } = composeFromShare(p.shared);
      // Only failures (an app that shared a file PeetMail can't read): just say so.
      if (subject || body || p.shared.files.length) {
        mail.showMail();
        mail.compose({ subject, body, attachments: p.shared.files });
      }
    }
    for (const f of p.shared.failed) mail.showToast({ text: `Couldn't attach ${f}`, error: true });
  }
  if (p.open) {
    mail.overlay = null;
    // A new message would cover the conversation: it goes to Drafts. (A reply stays with its own.)
    if (mail.composer && !mail.composerInline) mail.composer = null;
    mail.showMail();
    await mail.openRecent(p.open);
    const rest = { ...p, shared: null, open: null };
    if (!ready(rest)) return rest;
  }
  if (p.event) {
    calendar.selected = p.event;
    mail.overlay = "event";
  }
  // Each opens over the one before, which goes to Drafts.
  for (const url of p.mailto) mail.composeMailto(url);
  return null;
}

export function arrive(p: Pending) {
  waiting = [...waiting, p];
}

let showing = false;

/** Shows what's waiting, one at a time and in order, so the newest ends up on top. Stops at
 *  one that has to wait: an event can be opened for editing while the last one loads. */
export async function showWaiting() {
  if (showing) return; // that run gets to it
  showing = true;
  while (waiting.length && ready(waiting[0])) {
    const [p, ...later] = waiting;
    waiting = later;
    try {
      const rest = await handle(p);
      if (rest) waiting = [rest, ...waiting];
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
  }
  showing = false;
}

async function takePending() {
  try {
    const p = await api.takePending();
    if (!p.shared && !p.open && !p.event && !p.mailto.length) return;
    arrive(p);
    if (mail.overlay === "editevent") mail.showToast({ text: "Save or close the event, and what you opened will show." });
  } catch (e) {
    mail.showToast({ text: String(e), error: true });
  }
}

/** Starts listening; returns the cleanup. */
export function startHandoff(): () => void {
  const onPending = () => void takePending();
  // Android's plugin can only reach the page as a DOM event.
  if (platform === "android") window.addEventListener("peetmail-pending", onPending);
  const unlisten = onHandoff(onPending);
  const stop = $effect.root(() => {
    $effect(() => {
      if (waiting.length && ready(waiting[0])) untrack(() => void showWaiting());
    });
  });
  void unlisten.then(onPending); // what arrived before the page was listening
  return () => {
    stop();
    window.removeEventListener("peetmail-pending", onPending);
    unlisten.then((f) => f());
  };
}
