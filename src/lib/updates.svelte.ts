// Automatic updates: the Rust side checks, downloads and verifies; this mirrors its status
// for the footer and Settings, and asks it to install when the user says so.

import { api, onUpdateStatus, type UpdateChannel, type UpdateStatus } from "./api";
import { tick } from "svelte";
import { mail } from "./mail.svelte";

/** One line for Settings describing where updates stand. */
export function updateText(s: UpdateStatus): string {
  switch (s.state) {
    case "disabled":
      return s.message ?? "Updates aren't available in this build.";
    case "idle":
      return "Not checked yet.";
    case "checking":
      return "Checking…";
    case "waiting":
      return "Waiting for a release that supports your mailbox data. PeetMail will check again automatically.";
    case "available":
      return `${s.version} is available. Download when you're ready.`;
    case "verifying":
      return "Verifying update…";
    case "installing":
      return "Installing update…";
    case "downloading":
      return `Downloading ${s.version}…` + (s.total ? ` ${Math.min(100, Math.floor(100 * s.downloaded / s.total))}%` :
        s.downloaded ? ` ${(s.downloaded / 1048576).toFixed(1)} MB` : "");
    case "ready":
      return `${s.version} is ready. Restart to update.`;
    case "upToDate":
      return s.channel === s.installedChannel ? "Up to date." : "Waiting for the next build on this channel.";
    case "error":
      return `Couldn't update: ${s.message}`;
  }
}

const sessionKey = "peetmail.updateSession";

function captureSession() {
  const row = mail.current;
  return {
    mailbox: mail.mailbox, folder: mail.folderId, split: mail.splitIndex, view: mail.view, index: mail.selected,
    account: row?.accountId, conversation: row?.conversationId,
    listTop: document.querySelector('[data-testid="thread-list"]')?.scrollTop,
    readerTop: document.querySelector('[data-testid="reader"]')?.scrollTop,
  };
}

async function restoreSession(restarted: boolean) {
  const raw = localStorage.getItem(sessionKey);
  localStorage.removeItem(sessionKey);
  if (!raw || !restarted || !mail.account) return;
  const saved: ReturnType<typeof captureSession> = JSON.parse(raw);
  if (saved.view === "calendar") {
    mail.view = "calendar";
    return;
  }
  if (saved.mailbox === "inbox" && saved.split < mail.splits.length) await mail.switchSplit(saved.split);
  else if (saved.mailbox === "folder" || saved.mailbox === "label") {
    // It may have been deleted meanwhile: the inbox is already showing then.
    await mail.refreshFolders();
    const label = saved.mailbox === "label";
    if (!mail.folders.some((f) => f.id === saved.folder && !!f.label === label)) return;
    await mail.goTo(saved.mailbox, saved.folder);
  }
  else await mail.goTo(saved.mailbox);
  while (mail.threads.length <= saved.index) {
    const count = mail.threads.length;
    await mail.loadMore();
    if (mail.threads.length <= count) break;
  }
  const index = mail.threads.findIndex(t => t.accountId === saved.account && t.conversationId === saved.conversation);
  if (index < 0) return;
  mail.selected = index;
  // Rehydrate the reader without marking an unread conversation read again.
  if (saved.view === "reader") mail.view = "reader";
  if (mail.view === "reader" || mail.previewing) await mail.refresh();
  await tick();
  for (const [id, top] of [["thread-list", saved.listTop], ["reader", saved.readerTop]] as const) {
    const el = document.querySelector(`[data-testid="${id}"]`);
    if (!el || !top) continue;
    el.scrollTop = top;
    // Message frames report their height after the reader mounts. Stop trying
    // if the user scrolls or moves to another conversation.
    if (id === "reader" && el.scrollTop < top && el.firstElementChild) {
      let last = el.scrollTop;
      const observer = new ResizeObserver(() => {
        if (el.scrollTop !== last || mail.current?.conversationId !== saved.conversation ||
            mail.current?.accountId !== saved.account) return observer.disconnect();
        el.scrollTop = top;
        last = el.scrollTop;
        if (last >= top) observer.disconnect();
      });
      observer.observe(el.firstElementChild);
      setTimeout(() => observer.disconnect(), 3000);
    }
  }
}

class Updates {
  installing = $state(false);
  status = $state<UpdateStatus | null>(null);

  get ready() {
    return !this.installing && this.status?.state === "ready";
  }

  get busy() {
    return this.installing || ["checking", "downloading", "verifying", "installing"].includes(this.status?.state ?? "");
  }

  /** Events and command results can arrive out of order; keep the newest. */
  apply(s: UpdateStatus) {
    if (!this.status || s.seq >= this.status.seq) this.status = s;
  }

  /** Loads the status and follows it. Returns the unlisten function. */
  async init(mailReady: Promise<void>) {
    const unlisten = onUpdateStatus((s) => this.apply(s));
    this.apply(await api.updateStatus());
    mailReady.then(() => restoreSession(!!this.status?.restarted)).catch(() => {});
    return unlisten;
  }

  get cancellable() {
    return this.busy && !this.installing && this.status?.state !== "installing";
  }

  async cancel() {
    if (this.cancellable) this.apply(await api.cancelUpdate());
  }

  async check() {
    if (this.busy) return;
    try {
      this.apply(await api.checkForUpdates());
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
  }

  async preferences(automatic: boolean, metered: boolean) {
    try {
      this.apply(await api.updatePreferences(automatic, metered));
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
  }

  async setChannel(channel: UpdateChannel) {
    try {
      this.apply(await api.setUpdateChannel(channel));
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
  }

  /** Restarts into the downloaded version, unless a draft is open or a send is in flight. */
  async install() {
    if (!this.ready) return;
    if (mail.composer) {
      mail.showToast({ text: "Send or close your draft first, then restart to update.", error: true });
      return;
    }
    this.installing = true;
    try {
      // A search can contain private text. Keep only ordinary mailbox navigation.
      localStorage.removeItem(sessionKey);
      if (mail.search === null) localStorage.setItem(sessionKey, JSON.stringify(captureSession()));
    } catch { /* storage unavailable */ }
    try {
      await api.installUpdate();
    } catch (e) {
      try { localStorage.removeItem(sessionKey); } catch { /* storage unavailable */ }
      mail.showToast({ text: String(e), error: true });
    } finally {
      this.installing = false;
    }
  }
}

export const updates = new Updates();
