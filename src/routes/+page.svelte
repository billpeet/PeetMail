<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { api, onAgentStep, onCalendarChanged, onDraftsChanged, onMailChanged, onOutbox, onScheduledChanged, onSavedWithoutMeet, onSettingsChanged, onSyncStatus } from "#lib/api.js";
  import { settingsSync } from "#lib/settingsSync.svelte.js";
  import { calendar } from "#lib/calendar.svelte.js";
  import { calendars } from "#lib/calendars.svelte.js";
  import { eventSearch } from "#lib/eventSearch.svelte.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import { themes } from "#lib/themes.svelte.js";
  import { updates, updateText } from "#lib/updates.svelte.js";
  import { whatsNew } from "#lib/whatsnew.svelte.js";
  import { health } from "#lib/health.svelte.js";
  import HealthBanner from "#lib/components/HealthBanner.svelte";
  import AgentRequest from "#lib/components/AgentRequest.svelte";
  import AgentRequestBar from "#lib/components/AgentRequestBar.svelte";
  import WhatsNew from "#lib/components/WhatsNew.svelte";
  import Help from "#lib/components/Help.svelte";
  import Installation from "#lib/components/Installation.svelte";
  import Setup from "#lib/components/Setup.svelte";
  import ThreadList from "#lib/components/ThreadList.svelte";
  import Reader from "#lib/components/Reader.svelte";
  import ShortcutHelp from "#lib/components/ShortcutHelp.svelte";
  import Settings from "#lib/components/Settings.svelte";
  import Composer from "#lib/components/Composer.svelte";
  import Palette from "#lib/components/Palette.svelte";
  import { count } from "#lib/format.js";
  import { Columns2, MailCheck, PanelRight, Plane, Rows3, Search, Settings as SettingsIcon, SquarePen, X } from "@lucide/svelte";
  import CalendarView from "#lib/components/CalendarView.svelte";
  import Rail from "#lib/components/Rail.svelte";
  import EventDetails from "#lib/components/EventDetails.svelte";
  import QuickAdd from "#lib/components/QuickAdd.svelte";
  import EventEditor from "#lib/components/EventEditor.svelte";
  import ResizeHandle from "#lib/components/ResizeHandle.svelte";
  import RightPane from "#lib/components/RightPane.svelte";
  import ScheduledList from "#lib/components/ScheduledList.svelte";
  import DraftsList from "#lib/components/DraftsList.svelte";
  import SnoozePicker from "#lib/components/SnoozePicker.svelte";
  import { remindPresets } from "#lib/snooze.js";
  import Unsubscribe from "#lib/components/Unsubscribe.svelte";
  import FolderPicker from "#lib/components/FolderPicker.svelte";
  import { isDesktop, platform } from "#lib/platform.js";
  import { layout } from "#lib/layout.svelte.js";
  import CompactShell from "#lib/components/CompactShell.svelte";
  import { onBackButtonPress } from "@tauri-apps/api/app";
  import { startAndroid } from "#lib/android.svelte.js";
  import { agentRequests } from "#lib/agentRequests.svelte.js";
  import { startHandoff } from "#lib/handoff.svelte.js";
  import { defaultMail } from "#lib/defaultMail.svelte.js";
  import { outOfOffice } from "#lib/outOfOffice.svelte.js";
  import AttachmentViewer from "#lib/components/AttachmentViewer.svelte";
  import { openInApp, save, saveAll, viewer } from "#lib/attachments.svelte.js";
  import { printConversation } from "#lib/print.js";
  import { find } from "#lib/find.svelte.js";

  // `base`: signed in, nothing modal open (global keys). `ready`: base, in the mail views
  // (every mail binding hangs off it, so mail keys don't act on a hidden conversation
  // while the calendar is showing).
  // The reader's keys work around a draft under its conversation, unless you're typing in it.
  // Google can answer before the editor has closed and said the event is made: this comes after.
  let withoutMeet = $state(false);
  $effect(() => {
    if (!withoutMeet || mail.overlay === "editevent") return;
    withoutMeet = false;
    untrack(() => mail.showToast({ text: "The event is saved, but Google wouldn't add a Meet link" }));
  });

  const base = () => !!mail.account && mail.overlay === null && !mail.composerActive;
  const ready = () => base() && mail.view !== "calendar";
  const inCalendar = () => base() && mail.view === "calendar";
  /** The full calendar, not what a search of it found. A phone has a day at a time. */
  const inPeriod = () => inCalendar() && !layout.compact && !eventSearch.open;
  /** An answerable invite is on screen (reader, or the reading pane). */
  const hasInvite = () =>
    ready() &&
    !mail.batching &&
    (mail.view === "reader" || mail.previewing) &&
    !!mail.invite &&
    !mail.invite.event.isOrganizer &&
    !mail.invite.event.isCancelled &&
    mail.invite.meetingMessageType !== "meetingCancelled";
  /** The list holds conversations (Scheduled and Drafts hold messages, with their own keys). */
  const inThreads = () => ready() && !((mail.mailbox === "scheduled" || mail.mailbox === "drafts") && mail.search === null);
  const inList = () => inThreads() && mail.view === "list";
  const inSnoozed = () => ready() && mail.mailbox === "snoozed" && mail.search === null;
  const inReader = () => ready() && mail.view === "reader";
  const hasThread = () => ready() && !!mail.current;
  /** One conversation is on screen to answer: not while a selection covers the reading pane. */
  const hasOne = () => hasThread() && !mail.batching;
  /** A conversation is on screen, in the reader or the reading pane. */
  const reading = () => hasOne() && (mail.view === "reader" || mail.previewing);
  /** One with several messages to move between. */
  const between = () => reading() && mail.thread.length > 1;
  /** ctrl+f finds in the conversation on screen, also while you're answering it. */
  const canFind = () => !!mail.current && !mail.batching && mail.overlay === null && (mail.view === "reader" || (mail.view === "list" && mail.previewing)) && (!mail.composerActive || mail.composerInline) && !!mail.thread.length;
  /** An attachment is being looked at. */
  const inViewer = () => mail.overlay === "attachment" && !!viewer.item && viewer.messageId !== null;
  const inInbox = () => ready() && mail.search === null && mail.mailbox === "inbox";
  /** Focus is in a text field (the search box). */
  const typing = () => {
    const el = document.activeElement as HTMLElement | null;
    return !!el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
  };


  let searchInput: HTMLInputElement | undefined = $state();

  // Crash reports are on by default; say so once, with the way to turn them off.
  let privacyNotice = $state(false);
  api.privacy().then((p) => (privacyNotice = (p.configured || p.usageConfigured) && !p.noticeSeen)).catch(() => {});
  // After an update: the changelog lines not seen yet, once, when nothing else is open.
  whatsNew.init().catch(() => {});
  let whatsNewShown = false;
  $effect(() => {
    if (!whatsNewShown && mail.account && whatsNew.seen !== null && mail.overlay === null && !mail.composer && whatsNew.fresh.length) {
      whatsNewShown = true;
      mail.overlay = "whatsnew";
    }
  });

  // Which view an action happened in, for its timing (read by the keymap hook in +layout).
  $effect(() => {
    document.body.dataset.view = mail.overlay ?? mail.view;
  });
  function dismissPrivacyNotice(openSettings: boolean) {
    privacyNotice = false;
    api.dismissPrivacyNotice().catch(() => {});
    if (openSettings) mail.openSettings("privacy");
  }

  function focusSearch() {
    mail.startSearch();
    queueMicrotask(() => searchInput?.focus());
  }

  /** The mouse's back button (XButton1) steps back like Esc. */
  function onmouseup(e: MouseEvent) {
    if (e.button !== 3) return;
    e.preventDefault();
    if (mail.overlay) mail.overlay = null;
    else if (mail.composer) mail.composer = null;
    else if (mail.view === "reader") mail.back();
    else if (mail.search !== null) mail.endSearch();
  }

  function searchKeys(e: KeyboardEvent) {
    // Ctrl+Enter searches the server (a keymap binding) and, like Enter, moves to the results.
    if (e.key === "Enter" && e.ctrlKey) {
      searchInput?.blur();
      return;
    }
    if (e.key === "Enter" || e.key === "ArrowDown") {
      e.preventDefault();
      searchInput?.blur();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      searchInput?.blur();
      mail.endSearch();
    }
  }

  // A reply stays with its conversation: put away on leaving it, shown again on coming back.
  $effect(() => mail.followScreen());
  // Another account, or one signed in again: its calendars.
  const owners = $derived(mail.ownAccounts.map((a) => a.id).join());
  $effect(() => {
    void owners;
    untrack(() => void calendars.load());
  });

  /**
   * Android's back button: whatever Esc would do here (close a dialog, leave the
   * conversation, end the search), else back to the inbox, else PeetMail goes to the
   * background like any app's root screen.
   */
  function androidBack() {
    const target = (document.activeElement as HTMLElement | null) ?? document.body;
    const esc = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    target.dispatchEvent(esc);
    if (esc.defaultPrevented) return;
    if (mail.account && (mail.view !== "list" || mail.mailbox !== "inbox" || mail.splitIndex !== 0)) {
      mail.showMail();
      mail.switchSplit(0);
    } else {
      api.moveToBackground().catch(() => {});
    }
  }

  // Again when an account comes or goes, but not each time the list is read.
  const signedIn = $derived(mail.ownAccounts.map((a) => a.id).join(" "));
  $effect(() => (signedIn ? untrack(() => outOfOffice.watch(() => mail.ownAccounts.map((a) => a.id))) : undefined));

  // Agents leave the draft alone that you're writing in.
  const writing = $derived(mail.composerActive ? (mail.composer?.draftId ?? null) : null);
  $effect(() => void api.writingDraft(writing).catch(() => {}));

  onMount(() => {
    const back = platform === "android" ? onBackButtonPress(androidBack) : null;
    const stopAndroid = startAndroid();
    const stopHandoff = startHandoff();
    defaultMail.refresh();
    api.setClock(!!new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions().hour12).catch(() => {});
    const mailReady = mail.init();
    api.outboxStatus().then((s) => mail.setOutbox(s));
    mail.refreshScheduled();
    mail.refreshSnoozed();
    mail.refreshDrafts();
    const unlisten = [
      onMailChanged(() => mail.scheduleRefresh()),
      onSyncStatus((s) => (mail.sync = s)),
      onCalendarChanged(() => Promise.all([calendar.refresh(), calendars.load(), eventSearch.refresh()])),
      Promise.resolve(calendar.watchDate()),
      updates.init(mailReady),
      health.init(),
      agentRequests.init(),
      onScheduledChanged(() => mail.refreshScheduled()),
      onDraftsChanged(() => mail.refreshDrafts()),
      settingsSync.init(),
      onSettingsChanged((keys) => mail.reloadSettings(keys)),
      onSavedWithoutMeet(() => (withoutMeet = true)),
      onAgentStep((step) => step && mail.showToast({ text: `Agent: ${step.label[0].toLowerCase()}${step.label.slice(1)}`, step: step.id })),
      onOutbox((s) => {
        if (s.failed > mail.outbox.failed && s.lastError) mail.showToast({ text: `Couldn't sync a change: ${s.lastError}`, error: true });
        mail.setOutbox(s);
        // A scheduled send that just went out leaves the list.
        if (mail.scheduled.length) mail.refreshScheduled();
      }),
    ];

    const unregister = keymap.register([
      { id: "list.down", keys: "j", label: "Next conversation", group: "Navigate", when: inThreads, run: () => mail.move(1) },
      { id: "list.up", keys: "k", label: "Previous conversation", group: "Navigate", when: inThreads, run: () => mail.move(-1) },
      { id: "list.down.arrow", keys: "ArrowDown", label: "Next conversation", group: "Navigate", when: inList, run: () => mail.move(1) },
      { id: "list.up.arrow", keys: "ArrowUp", label: "Previous conversation", group: "Navigate", when: inList, run: () => mail.move(-1) },
      { id: "list.open", keys: "Enter", label: "Open conversation", group: "Navigate", when: inList, run: () => mail.open() },
      // Before reader.back: Esc closes the find box first.
      { id: "find.close", keys: "Escape", label: "Close find", group: "Read", when: () => find.open && canFind(), run: () => find.close() },
      { id: "reader.back", keys: "Escape", label: "Back to list", group: "Navigate", when: inReader, run: () => mail.back() },
      // Before search.clear: Esc lets go of a selection first, then closes the search.
      { id: "select.clear", keys: "Escape", label: "Clear selection", group: "Select", when: () => inList() && mail.batching, run: () => mail.clearChecked() },
      { id: "search.clear", keys: "Escape", label: "Clear search", group: "Navigate", when: () => inList() && mail.search !== null, run: () => mail.endSearch() },
      { id: "list.top", keys: "g g", label: "Jump to top", group: "Navigate", when: inList, run: () => mail.select(0) },
      { id: "list.bottom", keys: "G", label: "Jump to bottom", group: "Navigate", when: inList, run: () => mail.select(mail.threads.length - 1) },
      { id: "split.next", keys: "Tab", label: "Next split", group: "Navigate", when: inInbox, run: () => mail.cycleSplit(1) },
      { id: "split.prev", keys: "shift+Tab", label: "Previous split", group: "Navigate", when: inInbox, run: () => mail.cycleSplit(-1) },
      { id: "go.inbox", keys: "g i", label: "Go to inbox", group: "Go to", when: base, run: () => mail.switchSplit(0) },
      { id: "go.done", keys: "g e", label: "Done (archived)", group: "Go to", when: base, run: () => mail.goTo("done") },
      { id: "go.sent", keys: "g t", label: "Sent", group: "Go to", when: base, run: () => mail.goTo("sent") },
      { id: "go.all", keys: "g a", label: "All mail", group: "Go to", when: base, run: () => mail.goTo("all") },
      { id: "go.trash", keys: "g #", label: "Trash", group: "Go to", when: base, run: () => mail.goTo("trash") },
      { id: "go.junk", keys: "g !", label: "Junk (spam)", group: "Go to", when: base, run: () => mail.goTo("junk") },
      { id: "go.snoozed", keys: "g h", label: "Snoozed", group: "Go to", when: base, run: () => mail.goTo("snoozed") },
      { id: "go.scheduled", keys: "g s", label: "Scheduled messages", group: "Go to", when: base, run: () => mail.goTo("scheduled") },
      { id: "go.drafts", keys: "g d", label: "Drafts", group: "Go to", when: base, run: () => mail.goTo("drafts") },
      { id: "go.folder", keys: "g l", label: "Open folder or label", group: "Go to", when: base, run: () => mail.pickFolder() },
      { id: "go.requests", keys: "g r", label: "What agents ask you to send", group: "Go to", when: () => base() && agentRequests.waiting.length > 0, run: () => agentRequests.open() },
      { id: "go.calendar", keys: "g c", label: "Go to calendar", group: "Go to", when: base, run: () => (mail.view = "calendar") },
      { id: "section.mail", keys: "1", label: "Mail", group: "Go to", when: base, run: () => mail.showMail() },
      { id: "section.calendar", keys: "2", label: "Calendar", group: "Go to", when: base, run: () => (mail.view = "calendar") },
      { id: "section.chat", keys: "3", label: "Chat (its own window)", group: "Go to", when: () => base() && mail.hasChat, run: () => mail.openChat() },
      { id: "search", keys: "/", label: "Search", group: "Go to", when: () => base() && !(mail.view === "calendar" && !layout.compact), run: focusSearch },
      { id: "search.server", keys: "ctrl+Enter", label: "Search the server", group: "Go to", when: () => inThreads() && mail.canSearchServer, run: () => mail.searchServer() },
      { id: "calendar.new", keys: "C", label: "New event", group: "Calendar", when: base, run: () => (mail.overlay = "quickadd") },
      { id: "calendar.day", keys: "d", label: "Show a day", group: "Calendar", when: inPeriod, run: () => calendar.setSpan("day") },
      { id: "calendar.week", keys: "w", label: "Show a week", group: "Calendar", when: inPeriod, run: () => calendar.setSpan("week") },
      { id: "calendar.month", keys: "m", label: "Show a month", group: "Calendar", when: inPeriod, run: () => calendar.setSpan("month") },
      { id: "calendar.prev", keys: "ArrowLeft", label: "Previous day, week or month", group: "Calendar", when: inPeriod, run: () => calendar.shift(-1) },
      { id: "calendar.next", keys: "ArrowRight", label: "Next day, week or month", group: "Calendar", when: inPeriod, run: () => calendar.shift(1) },
      { id: "calendar.today", keys: "t", label: "Today", group: "Calendar", when: inPeriod, run: () => calendar.goToNow() },
      { id: "calendar.search", keys: "/", label: "Search events", group: "Calendar", when: () => inCalendar() && !layout.compact, run: () => eventSearch.start() },
      { id: "calendar.search.close", keys: "Escape", label: "Close the search", group: "Calendar", when: () => inCalendar() && eventSearch.open, run: () => eventSearch.end() },
      { id: "calendar.choose", keys: "", label: "Choose calendars", group: "Calendar", when: () => base() && mail.ownAccounts.some((a) => a.provider === "google"), run: () => mail.openSettings("calendar") },
      { id: "calendar.back", keys: "Escape", label: "Back to inbox", group: "Calendar", when: () => inCalendar() && !eventSearch.open, run: () => mail.back() },

      // A selection: triage keys act on all of it, and one z undoes it.
      { id: "select.toggle", keys: "x", label: "Select conversation", group: "Select", when: () => inList() && !!mail.current, run: () => mail.toggleChecked() },
      { id: "select.down", keys: "J", label: "Select and move down", group: "Select", when: inList, run: () => mail.extendChecked(1) },
      { id: "select.up", keys: "K", label: "Select and move up", group: "Select", when: inList, run: () => mail.extendChecked(-1) },
      { id: "select.down.arrow", keys: "shift+ArrowDown", label: "Select and move down", group: "Select", when: inList, run: () => mail.extendChecked(1) },
      { id: "select.up.arrow", keys: "shift+ArrowUp", label: "Select and move up", group: "Select", when: inList, run: () => mail.extendChecked(-1) },
      // Ctrl chords reach the keymap from text fields too; there Ctrl+A selects the text.
      { id: "select.all", keys: "ctrl+a", label: "Select all in this view", group: "Select", when: () => inList() && !typing(), run: () => mail.checkAll() },

      // In Done and Trash these bring mail back to the inbox; in Junk, e is "not spam" (Mail.triageFor).
      { id: "triage.archive", keys: "e", label: "Archive (in Done: back to Inbox; in Junk: not spam)", group: "Triage", when: hasThread, run: () => mail.triage(mail.triageFor("archive")) },
      { id: "triage.trash", keys: "#", label: "Delete (in Trash: restore)", group: "Triage", when: hasThread, run: () => mail.triage(mail.triageFor("trash")) },
      { id: "triage.spam", keys: "!", label: "Spam (in Junk: not spam)", group: "Triage", when: hasThread, run: () => mail.triage(mail.triageFor("spam")) },
      { id: "triage.read", keys: "u", label: "Toggle read", group: "Triage", when: () => hasThread() && !inSnoozed(), run: () => mail.toggleRead() },
      { id: "snoozed.wake", keys: "u", label: "Back to inbox now (in Snoozed)", group: "Triage", when: () => hasThread() && inSnoozed(), run: () => mail.unsnooze() },
      { id: "triage.readAll", keys: "ctrl+u", label: "Mark everything in this view as read", group: "Triage", when: () => inList() && !inSnoozed() && !typing(), run: () => mail.markViewRead() },
      { id: "triage.flag", keys: "s", label: "Toggle flag", group: "Triage", when: hasThread, run: () => mail.toggleFlag() },
      { id: "triage.snooze", keys: "h", label: "Snooze", group: "Triage", when: hasThread, run: () => mail.startSnooze() },
      { id: "triage.remind", keys: "H", label: "Remind me if nobody replies", group: "Triage", when: hasThread, run: () => mail.startRemind() },
      { id: "triage.mute", keys: "M", label: "Mute or unmute conversation", group: "Triage", when: hasThread, run: () => mail.toggleMute() },
      { id: "triage.block", keys: "B", label: "Block or unblock sender", group: "Triage", when: hasOne, run: () => mail.toggleBlock() },
      { id: "triage.move", keys: "l", label: "Move to folder, or label (Gmail)", group: "Triage", when: hasThread, run: () => mail.startMove() },
      { id: "triage.unsubscribe", keys: "U", label: "Unsubscribe from mailing list", group: "Triage", when: hasOne, run: () => mail.startUnsubscribe() },
      { id: "triage.undo", keys: "z", label: "Undo", group: "Triage", when: ready, run: () => mail.undo() },

      { id: "compose.new", keys: "c", label: "Compose", group: "Write", when: base, run: () => mail.compose() },
      { id: "compose.reply", keys: "r", label: "Reply", group: "Write", when: hasOne, run: () => mail.respond("reply") },
      { id: "compose.replyAll", keys: "a", label: "Reply all", group: "Write", when: hasOne, run: () => mail.respond("replyAll") },
      { id: "compose.forward", keys: "f", label: "Forward", group: "Write", when: hasOne, run: () => mail.respond("forward") },
      { id: "calendar.meeting", keys: "E", label: "Meeting with the people of this conversation", group: "Calendar", when: hasOne, run: () => mail.startMeeting() },

      { id: "layout.toggle", keys: "v", label: "Toggle reading pane", group: "App", when: ready, run: () => mail.toggleLayout() },
      { id: "calendar.pane", keys: "0", label: "Toggle calendar", group: "Calendar", when: base, run: () => mail.toggleCalendarPane() },
      { id: "app.pane", keys: "\\", label: "Toggle right pane", group: "App", when: base, run: () => mail.toggleRightPane() },
      { id: "invite.accept", keys: "y", label: "Accept invite", group: "Calendar", when: hasInvite, run: () => mail.rsvp("accept") },
      { id: "invite.maybe", keys: "m", label: "Maybe (tentative)", group: "Calendar", when: hasInvite, run: () => mail.rsvp("tentative") },
      { id: "invite.decline", keys: "n", label: "Decline invite", group: "Calendar", when: hasInvite, run: () => mail.rsvp("decline") },
      // Not n and p: with an invitation on screen, n declines it.
      { id: "reader.message.next", keys: ".", label: "Next message in the conversation", group: "Read", when: between, run: () => mail.stepMessage(1) },
      { id: "reader.message.prev", keys: ",", label: "Previous message in the conversation", group: "Read", when: between, run: () => mail.stepMessage(-1) },
      { id: "reader.message.toggle", keys: "o", label: "Open or fold the message", group: "Read", when: between, run: () => mail.toggleFocused() },
      { id: "reader.message.all", keys: "O", label: "Open or fold every message", group: "Read", when: between, run: () => mail.toggleAllMessages() },
      { id: "find.open", keys: "ctrl+f", label: "Find in the conversation", group: "Read", when: canFind, run: () => find.start() },
      { id: "find.next", keys: "F3", label: "Next match", group: "Read", when: () => find.open && canFind(), run: () => find.step(1) },
      { id: "find.prev", keys: "shift+F3", label: "Previous match", group: "Read", when: () => find.open && canFind(), run: () => find.step(-1) },
      { id: "find.list", keys: "ctrl+f", label: "Search", group: "Go to", when: () => inList() && !canFind(), run: focusSearch },
      { id: "reader.print", keys: "ctrl+p", label: "Print, or save as PDF", group: "Read", when: () => canFind() && isDesktop(), run: () => void printConversation() },
      // Left to the webview, it would print PeetMail's window.
      { id: "print.none", keys: "ctrl+p", label: "Print (with a message open)", group: "Read", when: () => !!mail.account && isDesktop() && !canFind(), run: () => mail.showToast({ text: inViewer() ? "Open it in its own app to print it" : "Open a message to print it" }) },
      { id: "reader.zoom.in", keys: "ctrl+=", label: "Larger messages", group: "Read", when: canFind, run: () => mail.zoomBy(1) },
      { id: "reader.zoom.out", keys: "ctrl+-", label: "Smaller messages", group: "Read", when: canFind, run: () => mail.zoomBy(-1) },
      { id: "reader.zoom.reset", keys: "ctrl+0", label: "Messages at their own size", group: "Read", when: canFind, run: () => mail.setZoom(100) },
      { id: "reader.attachments", keys: "A", label: "Look at the attachments", group: "Read", when: reading, run: () => void viewer.showCurrent() },
      { id: "reader.attachments.save", keys: "D", label: "Save all attachments", group: "Read", when: reading, run: () => void viewer.saveCurrent() },
      { id: "reader.web", keys: "W", label: "Open in Outlook or Gmail on the web", group: "Read", when: hasOne, run: () => void mail.onTheWeb("open") },
      { id: "reader.web.copy", keys: "", label: "Copy Outlook or Gmail link", group: "Read", when: hasOne, run: () => void mail.onTheWeb("copy") },
      { id: "attachment.next", keys: "ArrowRight", label: "Next attachment", group: "Attachments", when: inViewer, run: () => viewer.step(1) },
      { id: "attachment.prev", keys: "ArrowLeft", label: "Previous attachment", group: "Attachments", when: inViewer, run: () => viewer.step(-1) },
      { id: "attachment.save", keys: "s", label: "Save it to Downloads", group: "Attachments", when: inViewer, run: () => void save(viewer.messageId!, viewer.item!, " to Downloads") },
      { id: "attachment.saveAll", keys: "D", label: "Save all to Downloads", group: "Attachments", when: inViewer, run: () => void saveAll(viewer.messageId!) },
      { id: "attachment.open", keys: "o", label: "Open it in its app", group: "Attachments", when: inViewer, run: () => void openInApp(viewer.messageId!, viewer.item!) },
      { id: "attachment.zoom.in", keys: "ctrl+=", label: "Larger", group: "Attachments", when: inViewer, run: () => viewer.zoomBy(1) },
      { id: "attachment.zoom.out", keys: "ctrl+-", label: "Smaller", group: "Attachments", when: inViewer, run: () => viewer.zoomBy(-1) },
      { id: "attachment.zoom.reset", keys: "ctrl+0", label: "Fit", group: "Attachments", when: inViewer, run: () => (viewer.zoom = 100) },
      { id: "reader.images", keys: "i", label: "Load images", group: "Read", when: inReader, run: () => (mail.imagesFor = mail.threadFor) },
      { id: "reader.images.always", keys: "I", label: "Always load images from this sender, or stop", group: "Read", when: reading, run: () => mail.toggleSenderImages() },
      { id: "reader.quotes", keys: "q", label: "Show or hide quoted text", group: "Read", when: () => inReader() || (inThreads() && mail.previewing), run: () => mail.toggleQuotes() },

      { id: "app.palette", keys: "ctrl+k", label: "Command palette", group: "App", when: () => !!mail.account && !mail.composerActive && mail.overlay !== "palette", run: () => (mail.overlay = "palette") },
      { id: "app.quit", keys: "ctrl+q", label: "Quit PeetMail", group: "App", when: () => !!mail.account && isDesktop(), run: () => api.quitApp() },
      { id: "app.update.install", keys: "ctrl+shift+u", label: "Restart to update", group: "App", when: () => !!mail.account && updates.ready, run: () => updates.install() },
      { id: "app.help.docs", keys: "F1", label: "Help", group: "App", when: () => !mail.composerActive && mail.overlay !== "docs", run: () => mail.openHelp() },
      { id: "app.health.dismiss", keys: "", label: "Dismiss warnings", group: "App", when: () => health.visible.length > 0, run: () => health.dismiss() },
      { id: "app.feedback", keys: "", label: "Report a problem", group: "App", when: () => !mail.composerActive, run: () => mail.openHelp("report") },
      { id: "app.whatsnew", keys: "", label: "What's new", group: "App", when: () => !!mail.account, run: () => (mail.overlay = "changelog") },
      { id: "app.defaultMail", keys: "", label: "Make PeetMail the default mail app", group: "App", when: () => base() && defaultMail.is === false, run: () => defaultMail.choose() },
      { id: "app.updates", keys: "", label: "Update settings", group: "App", when: base, run: () => mail.openSettings("updates") },
      ...(["stable", "canary"] as const).map(channel => ({
        id: "app.update." + channel, keys: "", label: channel === "stable" ? "Switch to Stable" : "Switch to Canary", group: "App",
        when: () => base() && !!updates.status && updates.status.state !== "disabled" && updates.status.channel !== channel && !updates.installing,
        run: () => updates.setChannel(channel),
      })),
      { id: "app.update.automatic", keys: "", label: "Toggle automatic update downloads", group: "App",
        when: () => base() && !!updates.status && updates.status.state !== "disabled",
        run: () => updates.status && updates.preferences(!updates.status.automatic, updates.status.metered) },
      { id: "app.update.metered", keys: "", label: "Toggle update downloads on metered connections", group: "App",
        when: () => base() && !!updates.status?.automatic && updates.status.state !== "disabled",
        run: () => updates.status && updates.preferences(updates.status.automatic, !updates.status.metered) },
      { id: "app.update.cancel", keys: "", label: "Cancel update check or download", group: "App", when: () => updates.cancellable, run: () => updates.cancel() },
      { id: "app.update.check", keys: "", label: "Check for updates", group: "App", when: () => !!mail.account && !updates.busy, run: () => updates.check() },
      { id: "app.sync", keys: "ctrl+r", label: "Sync now", group: "App", when: base, run: () => mail.syncNow() },
      { id: "app.settings", keys: "ctrl+,", label: "Settings", group: "App", when: base, run: () => mail.openSettings() },
      { id: "app.outOfOffice", keys: "", label: "Out of office replies", group: "App", when: base, run: () => mail.openSettings("away") },
      { id: "app.appearance", keys: "", label: "Themes", group: "App", when: base, run: () => mail.openSettings("appearance") },
      { id: "app.settingsSync", keys: "", label: "Settings sync", group: "App", when: base, run: () => mail.openSettings("sync") },
      { id: "app.settingsSync.now", keys: "", label: "Sync settings now", group: "App", when: () => base() && settingsSync.on, run: () => settingsSync.syncNow().catch((e) => mail.showToast({ text: String(e), error: true })) },
      { id: "app.help", keys: "?", label: "Keyboard shortcuts", group: "App", when: () => !!mail.account && !mail.composerActive, run: () => (mail.overlay = mail.overlay === "help" ? null : "help") },
      // The event editor handles Esc itself (it asks before discarding changes).
      { id: "app.close", keys: "Escape", label: "Close dialog", group: "App", when: () => mail.overlay !== null && mail.overlay !== "editevent", run: () => {
        mail.overlay = null;
        calendar.selected = null;
      } },
    ]);

    return () => {
      unregister();
      unlisten.forEach((p) => p.then((f) => f()));
      back?.then((l) => l.unregister());
      stopAndroid();
      stopHandoff();
    };
  });

  // Each theme is a command (Ctrl+K, "harbour"), the user's own included. Untracked: registering
  // changes the list it reads.
  $effect(() => {
    const failed = (e: unknown) => mail.showToast({ text: String(e), error: true });
    const commands = [
      ...(["system", "light", "dark"] as const).map((a) => ({
        id: `appearance.${a}`, keys: "", label: a === "system" ? "Appearance: match the system" : a === "light" ? "Light appearance" : "Dark appearance", group: "Theme",
        when: base, run: () => void themes.setAppearance(a).catch(failed),
      })),
      ...themes.all.map((t) => ({
        id: `theme.${t.id}`, keys: "", label: `Theme: ${t.name}`, group: themes.custom.includes(t) ? "Your themes" : "Themes",
        when: base, run: () => void themes.pick(t.id).catch(failed),
      })),
    ];
    return untrack(() => {
      const off = keymap.register(commands);
      return () => untrack(off);
    });
  });

  const showPane = $derived(mail.boot?.preferences.showRightPane ?? true);

  // Preview layout: list width (resizable, saved) next to the reading pane.
  const LIST_DEFAULT = 420;
  const LIST_MIN = 300;
  let viewport = $state(typeof window === "undefined" ? 1920 : window.innerWidth);
  const listMax = $derived(Math.max(LIST_MIN, Math.min(800, viewport - 480 - (showPane ? 320 : 0))));
  let listDrag = $state<number | null>(null);
  const listWidth = $derived(
    Math.round(Math.max(LIST_MIN, Math.min(listDrag ?? mail.boot?.preferences.listWidth ?? LIST_DEFAULT, listMax))),
  );

  const syncLabel = $derived(
    mail.sync.state === "syncing" ? "Syncing…" : mail.sync.state === "error" ? "Sync error" : "Up to date",
  );
</script>

<!-- Files dropped outside the composer are ignored; without this WebView2 would open them in place of the app. -->
<svelte:window {onmouseup} onfocus={() => defaultMail.refresh()} ondragover={(e) => e.preventDefault()} ondrop={(e) => e.preventDefault()} bind:innerWidth={viewport} />

<div class="flex h-full flex-col bg-ink-950 text-ink-100">
  {#if mail.account}<AgentRequestBar />{/if}
  {#if !mail.boot}
    <!-- bootstrap is a single local query; nothing to show -->
  {:else if !mail.account}
    <Setup />
  {:else if layout.compact}
    <CompactShell />
  {:else}
    <div class="flex min-h-0 flex-1">
    <Rail />
    {#if mail.view === "calendar"}
      <CalendarView />
    {:else}
    <div class="flex min-w-0 flex-1 flex-col">
    <header data-testid="inbox" class="flex h-14 shrink-0 items-center gap-1 border-b border-ink-800 px-4 text-[15px]">
      {#if mail.search === null && mail.mailbox !== "inbox"}
        <h2 data-testid="mailbox-title" data-mailbox={mail.mailbox} class="px-3 py-1.5 font-semibold text-ink-100" title={mail.shownFolder?.parentPath ? `In ${mail.shownFolder.parentPath}` : undefined}>{mail.title}</h2>
        <span data-testid="thread-count" class="ml-3 text-xs text-ink-500">
          {mail.mailbox === "drafts" ? count(mail.drafts.length, "draft") : mail.mailbox === "scheduled" ? count(mail.scheduled.length, "message") : count(mail.conversationCount, "conversation")}
        </span>
      {:else if mail.search === null}
        <nav data-testid="splits" class="flex items-center gap-1">
          {#each mail.visibleSplits as i (mail.splits[i].name)}
            {@const s = mail.splits[i]}
            <button
              data-testid="split-tab"
              data-active={i === mail.splitIndex}
              data-unread={s.unread > 0}
              title={`${count(s.count, "conversation")}, ${s.unread} unread`}
              onclick={() => mail.switchSplit(i)}
              class={[
                "rounded-md px-3 py-1.5",
                i === mail.splitIndex ? "bg-ink-800 text-ink-100" : "text-ink-500 hover:bg-ink-900 hover:text-ink-100",
                // Bold means "has unread", on any tab.
                s.unread > 0 && "font-semibold",
              ]}
            >
              {s.name}
              <span data-testid="split-count" class="ml-1 text-xs tabular-nums">{s.count}</span>
            </button>
          {/each}
        </nav>
        <span data-testid="thread-count" class="ml-3 text-xs text-ink-500">{count(mail.conversationCount, "conversation")}</span>
      {:else}
        <Search size={16} class="ml-2 text-ink-500" />
        <input
          data-testid="search-input"
          bind:this={searchInput}
          value={mail.search}
          oninput={(e) => mail.setSearch(e.currentTarget.value)}
          onkeydown={searchKeys}
          placeholder="from:sam is:unread budget"
          spellcheck="false"
          autocomplete="off"
          class="min-w-0 flex-1 bg-transparent px-1 text-ink-100 outline-none select-text"
        />
        <span data-testid="thread-count" class="text-xs text-ink-500">{count(mail.conversationCount, "conversation")}</span>
        <button data-testid="search-close" title="Close search (Esc)" aria-label="Close search" onclick={() => mail.endSearch()} class="icon-btn"><X size={16} /></button>
      {/if}
      {#if mail.batching}
        <span data-testid="selection-count" class="ml-3 flex items-center gap-2 rounded-md bg-ink-800 px-2 py-0.5 text-xs text-ink-100">
          {mail.batch.length} selected
          <button data-testid="selection-clear" title="Clear selection (Esc)" aria-label="Clear selection" onclick={() => mail.clearChecked()} class="text-ink-500 hover:text-ink-100"><X size={12} /></button>
        </span>
      {/if}
      <span class="ml-auto flex items-center gap-1 pl-4">
        <button data-testid="header-compose" title="Compose (C)" aria-label="Compose" onclick={() => mail.compose()} class="icon-btn"><SquarePen size={17} /></button>
        {#if mail.hasUnread}
          <button data-testid="mark-view-read" title="Mark everything here as read (Ctrl+U)" aria-label="Mark everything here as read" onclick={() => mail.markViewRead()} class="icon-btn"><MailCheck size={17} /></button>
        {/if}
        {#if mail.search === null}
          <button data-testid="header-search" title="Search (/)" aria-label="Search" onclick={focusSearch} class="icon-btn"><Search size={17} /></button>
        {/if}
        <button
          data-testid="toggle-layout"
          title={mail.previewing ? "List only (V)" : "List and reading pane (V)"}
          aria-label="Toggle reading pane"
          onclick={() => mail.toggleLayout()}
          class={["icon-btn", mail.previewing && "text-ink-100"]}
        >{#if mail.previewing}<Rows3 size={17} />{:else}<Columns2 size={17} />{/if}</button>
        <button
          data-testid="toggle-pane"
          title={`${showPane ? "Hide" : "Show"} right pane (\\)`}
          aria-label="Toggle right pane"
          onclick={() => mail.toggleRightPane()}
          class={["icon-btn hidden xl:inline-flex", showPane && "text-ink-100"]}
        ><PanelRight size={17} /></button>
      </span>
    </header>

    <main data-testid="main" data-layout={mail.previewing ? "preview" : "list"} class="flex min-h-0 flex-1">
      {#if mail.mailbox === "scheduled" && mail.search === null}
        <div class="min-w-0 flex-1"><ScheduledList /></div>
      {:else if mail.mailbox === "drafts" && mail.search === null}
        <div class="min-w-0 flex-1"><DraftsList /></div>
      {:else if mail.view === "reader"}
        <div class="min-w-0 flex-1"><Reader /></div>
      {:else if mail.previewing}
        <div data-testid="preview-list" data-width={listWidth} style:width="{listWidth}px" class="relative shrink-0 border-r border-ink-800">
          <ThreadList />
          <ResizeHandle
            edge="right"
            testid="list-resize"
            label="Resize message list"
            value={listWidth}
            min={LIST_MIN}
            max={listMax}
            defaultValue={LIST_DEFAULT}
            onpreview={(w) => (listDrag = w)}
            onchange={(w) => mail.setPreference("listWidth", w)}
          />
        </div>
        <div data-testid="preview-pane" class="min-w-0 flex-1">
          {#if mail.batching}
            <div data-testid="selection-summary" class="grid h-full place-items-center text-sm text-ink-500">
              <div class="space-y-3 text-center">
                <p class="text-base text-ink-100">{count(mail.batch.length, "conversation")} selected</p>
                <p><kbd>e</kbd> archive · <kbd>#</kbd> delete · <kbd>u</kbd> read · <kbd>s</kbd> flag · <kbd>h</kbd> snooze</p>
                <p><kbd>x</kbd> select or deselect · <kbd>Esc</kbd> clear</p>
              </div>
            </div>
          {:else if mail.current}
            <Reader />
          {:else}
            <div class="grid h-full place-items-center text-sm text-ink-500">Nothing selected</div>
          {/if}
        </div>
      {:else}
        <div class="min-w-0 flex-1"><ThreadList /></div>
      {/if}
    </main>
    </div>
    {/if}
    <!-- Hidden on narrow windows (< 1280px) so the list keeps its room. -->
    {#if showPane}<div class="hidden xl:flex"><RightPane /></div>{/if}
    </div>

    <footer class="flex h-8 shrink-0 items-center gap-4 border-t border-ink-800 bg-chrome px-4 text-xs text-ink-500">
      <span data-testid="sync-status" data-state={mail.sync.state} class={mail.sync.state === "error" ? "text-danger" : ""} title={mail.sync.message ?? ""}>{syncLabel}</span>
      {#if mail.outbox.pending && mail.outboxSlow}<span data-testid="outbox-pending">Sending {count(mail.outbox.pending, "change")}…</span>{/if}
      {#if mail.outbox.failed}<span data-testid="outbox-failed" class="text-danger" title={mail.outbox.lastError ?? ""}>{mail.outbox.failed} failed</span>{/if}
      {#if mail.scheduled.length}
        <button data-testid="footer-scheduled" onclick={() => mail.goTo("scheduled")} class="hover:text-ink-100" title="Scheduled messages (g s)">
          {count(mail.scheduled.length, "scheduled message")}
        </button>
      {/if}
      {#if updates.ready}
        <button data-testid="update-ready" onclick={() => updates.install()} class="text-accent hover:text-ink-100" title="Restart to update (Ctrl+Shift+U)">
          {updates.status?.version} is ready · {updates.status?.channel !== updates.status?.installedChannel ? `restart to switch to ${updates.status?.channel === "stable" ? "Stable" : "Canary"}` : "restart to update"} <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>U</kbd>
        </button>
      {:else if updates.status?.state === "error" || updates.status?.state === "available"}
        <button data-testid="update-retry" class="text-accent hover:text-ink-100" onclick={() => updates.check()}>
          {updates.status.state === "error" ? "Update failed · Retry" : "Update available · Download"}
        </button>
      {:else if updates.installing}
        <span>Installing update…</span>
      {:else if updates.status && updates.busy && updates.status.state !== "checking"}
        <span data-testid="update-progress">{updateText(updates.status)}</span>
      {/if}
      {#if keymap.pending.length}<span class="text-ink-300">{keymap.pending.join(" ")} …</span>{/if}
      <span class="ml-auto flex items-center gap-3">
        <button data-testid="footer-palette" onclick={() => (mail.overlay = "palette")} class="hover:text-ink-100"><kbd>Ctrl</kbd> <kbd>K</kbd> commands</button>
        <button data-testid="footer-help" onclick={() => (mail.overlay = "help")} class="hover:text-ink-100"><kbd>?</kbd> shortcuts</button>
        <!-- With several accounts, a legend for the coloured dots on mail and events; click
             one to hide or show that account's mail and events. -->
        <span data-testid="footer-accounts" class="flex items-center gap-3 text-ink-500">
          {#if mail.accounts.length > 1}
            {#each mail.accounts as a (a.id)}
              {@const hidden = mail.hiddenIds.includes(a.id)}
              <button
                data-testid="footer-account"
                data-email={a.email}
                data-hidden={hidden}
                aria-pressed={!hidden}
                onclick={() => mail.toggleAccount(a.id)}
                title="{a.sharedVia ? 'Shared mailbox' : a.provider === 'google' ? 'Gmail' : 'Microsoft'} · click to {hidden ? 'show' : 'hide'} {a.sharedVia ? "its mail" : "this account's mail and events"}"
                class={["flex max-w-56 items-center gap-1.5 hover:text-ink-100"]}
              >
                <span class={["size-2 shrink-0 rounded-full", hidden ? "border border-ink-500 bg-transparent" : mail.accountColor(a.id)]}></span>
                <span class={["truncate", hidden && "line-through"]}>{a.email}</span>
              </button>
            {/each}
          {:else}
            {mail.account.email}
          {/if}
        </span>
        {#if mail.accounts.some((a) => outOfOffice.isActive(a.id))}
          <button data-testid="footer-out-of-office" title="Out-of-office replies are on. Click to change them." onclick={() => mail.openSettings("away")} class="flex items-center gap-1.5 text-warning hover:text-ink-100"><Plane size={13} /> Out of office</button>
        {/if}
        <button data-testid="footer-settings" title="Settings (Ctrl+,)" aria-label="Settings" onclick={() => mail.openSettings()} class="icon-btn size-6"><SettingsIcon size={14} /></button>
      </span>
    </footer>
  {/if}

  {#if mail.toast}
    <div
      data-testid="toast"
      class={[
        "fixed left-1/2 z-40 -translate-x-1/2 rounded-md border px-4 py-2 text-sm shadow-xl select-text",
        layout.compact ? "bottom-[calc(5rem+var(--safe-bottom))] w-max max-w-[calc(100vw-2rem)]" : "bottom-10",
        mail.toast.error ? "border-danger/40 bg-danger-surface text-danger" : "border-ink-700 bg-ink-800 text-ink-100",
      ]}
    >
      {mail.toast.text}
      {#if mail.toast.step != null}
        {@const step = mail.toast.step}
        <button data-testid="toast-undo-step" onclick={() => mail.undoAgentStep(step)} class="-my-1 ml-3 rounded px-2 py-1 font-semibold text-accent">Undo</button>
      {:else if mail.toast.undo}
        {#if layout.compact}
          <button data-testid="toast-undo" onclick={() => mail.undo()} class="-my-1 ml-3 rounded px-2 py-1 font-semibold text-accent">Undo</button>
        {:else}
          <span class="ml-3 text-ink-500"><kbd>z</kbd> undo</span>
        {/if}
      {/if}
    </div>
  {/if}

  {#if mail.account && privacyNotice && mail.overlay === null}
    <div data-testid="privacy-notice" role="status" class="fixed {layout.compact ? 'right-4 bottom-[calc(5rem+var(--safe-bottom))]' : 'bottom-10'} left-4 z-30 max-w-sm space-y-2 rounded-lg border border-ink-700 bg-ink-900 p-4 text-sm text-ink-300 shadow-xl">
      <p>PeetMail sends crash reports and usage and performance data so problems get found and fixed. Mail, addresses, names and sign-in details are never included.</p>
      <div class="flex justify-end gap-2">
        <button data-testid="privacy-notice-settings" onclick={() => dismissPrivacyNotice(true)} class="rounded-md px-3 py-1 text-ink-300 hover:text-ink-100">Settings</button>
        <button data-testid="privacy-notice-ok" onclick={() => dismissPrivacyNotice(false)} class="rounded-md bg-accent px-3 py-1 font-medium text-ink-950">Got it</button>
      </div>
    </div>
  {/if}

  {#if mail.overlay === null && !mail.composerActive}<HealthBanner />{/if}

  {#if mail.error}
    <div data-testid="app-error" class="fixed right-4 {layout.compact ? 'left-4 bottom-[calc(5rem+var(--safe-bottom))]' : 'bottom-10'} max-w-md rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-sm text-danger select-text">
      {mail.error}
    </div>
  {/if}
</div>

<!-- Replies to the conversation on screen are written inline in the reader instead. -->
{#if mail.composer && !mail.composerInline}{#key mail.composer}<Composer />{/key}{/if}
{#if mail.overlay === "help"}<ShortcutHelp />{/if}
{#if mail.overlay === "docs"}<Help />{/if}
{#if mail.overlay === "whatsnew"}<WhatsNew mode="new" />{/if}
{#if mail.overlay === "changelog"}<WhatsNew mode="all" />{/if}
{#if mail.overlay === "settings"}<Settings />{/if}
{#if mail.overlay === "attachment"}<AttachmentViewer />{/if}
{#if mail.overlay === "agentrequest"}<AgentRequest />{/if}
{#if mail.overlay === "palette"}<Palette />{/if}
{#if mail.overlay === "event"}<EventDetails />{/if}
{#if mail.overlay === "quickadd"}<QuickAdd />{/if}
{#if mail.overlay === "editevent" && calendar.editing}<EventEditor />{/if}
{#if mail.overlay === "unsubscribe" && mail.leaving}
  <Unsubscribe list={mail.leaving.name} way={mail.leaving.way} address={mail.accountOf(mail.leaving.accountId)?.email ?? "you"} onclose={() => (mail.overlay = null)} />
{/if}
{#if mail.overlay === "snooze"}
  {@const targets = mail.snoozeTargets}
  <SnoozePicker target={targets.length > 1 ? `${targets.length} conversations` : targets[0]?.subject || "(no subject)"} onchoose={(at) => mail.snooze(at)} onclose={() => (mail.overlay = null)}>
    {#snippet note()} · <kbd>g</kbd> <kbd>h</kbd> shows snoozed mail{/snippet}
  </SnoozePicker>
{/if}
{#if mail.overlay === "remind"}
  {@const targets = mail.snoozeTargets}
  <SnoozePicker
    target={targets.length > 1 ? `${targets.length} conversations` : targets[0]?.subject || "(no subject)"}
    prompt="If nobody replies, remind me…"
    verb="set"
    presets={remindPresets()}
    onchoose={(at) => mail.remind(at)}
    onremove={mail.remindersPicked ? () => mail.remind(null) : undefined}
    onclose={() => (mail.overlay = null)}
  >
    {#snippet note()} · <kbd>g</kbd> <kbd>h</kbd> shows what's waiting{/snippet}
  </SnoozePicker>
{/if}
{#if mail.overlay === "folders"}<FolderPicker mode="open" />{/if}
{#if mail.overlay === "move"}<FolderPicker mode="move" />{/if}
{#if platform === "linux"}<Installation />{/if}
