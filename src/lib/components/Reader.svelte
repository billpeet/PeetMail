<script lang="ts">
  import { mail } from "#lib/mail.svelte.js";
  import { formatSendAt, longDate, senderName } from "#lib/format.js";
  import type { MessageRow, Recipient } from "#lib/api.js";
  import MessageBody from "./MessageBody.svelte";
  import Attachments from "./Attachments.svelte";
  import InviteCard from "./InviteCard.svelte";
  import Composer from "./Composer.svelte";
  import FindBar from "./FindBar.svelte";
  import { untrack } from "svelte";
  import { find } from "#lib/find.svelte.js";
  import { AlarmClock, Archive, ArchiveRestore, ArrowLeft, Ban, BellOff, BellRing, CalendarPlus, ChevronDown, ChevronUp, Ellipsis, Flag, ExternalLink, FolderInput, Forward, Image, ImageOff, Inbox, Link, Mail, Maximize2, Printer, Reply, ReplyAll, Search, ShieldAlert, ShieldCheck, Tag, TextQuote, Trash2 } from "@lucide/svelte";
  import LabelChip from "./LabelChip.svelte";
  import { layout } from "#lib/layout.svelte.js";
  import { pageSwipe } from "#lib/gestures.js";
  import { isForward } from "#lib/quotes.js";
  import { printConversation } from "#lib/print.js";
  import { isDesktop } from "#lib/platform.js";

  /** Shown as the reading pane beside the list (preview layout), not full width. */
  const inPane = $derived(mail.previewing && mail.view === "list");

  const flagged = $derived(mail.current?.isFlagged ?? false);
  /** The reply or forward drafted for this conversation, if any. */
  const threadDraft = $derived(mail.current && mail.threadFor ? mail.draftFor(mail.current.accountId, mail.threadFor) : undefined);
  // In Done, e brings the conversation back to the inbox; in Trash, e and # restore it;
  // in Junk, e and ! mean "not spam".
  const archiveAction = $derived(mail.triageFor("archive"));
  const archiveBack = $derived(archiveAction === "moveToInbox" || archiveAction === "notSpam");
  const trashBack = $derived(mail.triageFor("trash") === "moveToInbox");
  const notSpam = $derived(mail.triageFor("spam") === "notSpam");

  const gmail = $derived(!!mail.current && mail.accountOf(mail.current.accountId)?.provider === "google");
  /** The labels on any message shown. */
  const labels = $derived(mail.labelsOf(mail.thread.flatMap((m) => m.labels ?? []), { withShown: true }));

  /** Label for meeting messages: invitations, updates, and how people answered. */
  function meetingLabel(m: MessageRow): { text: string; tone: string } | null {
    const mine = m.folderRole === "sentitems" || mail.isMe(m.fromAddress);
    switch (m.meetingMessageType) {
      case "meetingRequest": {
        const earlier = mail.thread.some((o) => o.meetingMessageType === "meetingRequest" && o.receivedAt < m.receivedAt);
        return { text: earlier ? "Updated invitation" : "Invitation", tone: "bg-mine text-accent" };
      }
      case "meetingAccepted":
        return { text: mine ? "You accepted" : "Accepted", tone: "bg-success-surface text-success" };
      case "meetingTenativelyAccepted":
      case "meetingTentativelyAccepted":
        return { text: mine ? "You said maybe" : "Tentative", tone: "bg-warning-surface text-warning" };
      case "meetingDeclined":
        return { text: mine ? "You declined" : "Declined", tone: "bg-danger-surface text-danger" };
      case "meetingCancelled":
        return { text: "Cancelled", tone: "bg-danger-surface text-danger" };
      default:
        return null;
    }
  }

  const images = $derived(mail.imagesFor !== null && mail.imagesFor === mail.threadFor);
  const quotes = $derived(mail.quotesFor !== null && mail.quotesFor === mail.threadFor);

  // Newest and unread messages start expanded; the rest collapse to one line.
  // Initialise once per conversation, after its messages have loaded, so background
  // refreshes don't undo what the user expanded.
  let initializedFor: string | null = null;

  $effect(() => {
    const msgs = mail.thread;
    const conv = mail.threadFor;
    if (!msgs.length || conv === initializedFor) return;
    initializedFor = conv;
    const open = new Set(msgs.filter((m) => !m.isRead).map((m) => m.id));
    const last = msgs.at(-1);
    if (last) open.add(last.id);
    mail.expanded = open;
    mail.focusedId = null;
  });

  // Stepping to a message (. and ,) brings its top into view.
  let stepped = mail.focusTick;
  $effect(() => {
    if (mail.focusTick === stepped) return;
    stepped = mail.focusTick;
    const box = readerEl;
    const el = untrack(() => box?.querySelector<HTMLElement>(`[data-message-id="${mail.focusedId}"]`));
    if (!box || !el) return;
    const top = el.getBoundingClientRect().top - box.getBoundingClientRect().top;
    if (top < 0 || top + Math.min(el.offsetHeight, box.clientHeight * 0.6) > box.clientHeight) box.scrollTop += top - 12;
  });
  $effect(() => {
    find.scroller = readerEl ?? null;
  });

  const muted = $derived(!!mail.current && mail.isMuted(mail.current));
  const sender = $derived(mail.senderMessage?.fromAddress ?? null);
  const blocked = $derived(mail.isBlocked(sender));
  const senderImages = $derived(mail.alwaysLoadsImages(sender));

  /** Everyone's address, for the tooltip: a name can say anything. */
  const inFull = (m: MessageRow) => [...m.to, ...m.cc].map((r) => (r.name && r.name !== r.address ? `${r.name} <${r.address}>` : r.address)).join("\n");
  const names = (list: Recipient[]) => list.map((r) => senderName(r.name, r.address)).join(", ");

  // Phone: flick left for the next conversation, right for the previous (j / k).
  let readerEl: HTMLDivElement | undefined = $state();
  let touch: { x: number; y: number; at: number } | null = null;
  function flip(dir: "next" | "prev" | null) {
    if (!dir || !layout.compact || mail.composerActive || more) return;
    mail.move(dir === "next" ? 1 : -1);
  }
  function touchStart(e: TouchEvent) {
    touch = e.touches.length === 1 ? { x: e.touches[0].clientX, y: e.touches[0].clientY, at: e.timeStamp } : null;
  }
  function touchEnd(e: TouchEvent) {
    const t = touch;
    touch = null;
    if (!t) return;
    const end = e.changedTouches[0];
    flip(pageSwipe(end.clientX - t.x, end.clientY - t.y, e.timeStamp - t.at));
  }
  // Flicks over a message body, handed up from its frame (MessageBody).
  $effect(() => {
    const el = readerEl;
    if (!el) return;
    const onSwipe = (e: Event) => flip((e as CustomEvent<"next" | "prev">).detail);
    el.addEventListener("pm-swipe", onSwipe);
    return () => el.removeEventListener("pm-swipe", onSwipe);
  });

  // The actions that don't fit the toolbar (on a phone, the bottom bar).
  let more = $state(false);
  function fromMenu(run: () => void) {
    more = false;
    run();
  }
  /** Esc (Android's back) closes the menu before leaving the conversation. */
  function closeMenuFirst(e: KeyboardEvent) {
    if (e.key !== "Escape" || !more) return;
    e.preventDefault();
    e.stopPropagation();
    more = false;
  }
</script>

<svelte:window onkeydowncapture={closeMenuFirst} />

{#snippet action(testid: string, label: string, run: () => void, Icon: typeof Archive, extra = "")}
  <button data-testid={testid} title={label} aria-label={label} onclick={run} class="icon-btn {layout.compact ? 'size-11' : ''} {extra}">
    <Icon size={layout.compact ? 20 : 17} />
  </button>
{/snippet}

{#snippet menuItem(testid: string, label: string, run: () => void, Icon: typeof Archive, extra = "", keys = "")}
  <button data-testid={testid} role="menuitem" onclick={() => fromMenu(run)} class={["flex w-full items-center gap-3 px-4 text-left text-ink-100", layout.compact ? "min-h-12 text-[15px]" : "min-h-9 text-sm hover:bg-ink-800", extra]}>
    <Icon size={layout.compact ? 19 : 16} class="shrink-0 text-ink-500" /><span class="min-w-0 flex-1 truncate">{label}</span>
    {#if keys && !layout.compact}<span class="shrink-0 text-xs text-ink-500">{#each keys.split(" ") as k (k)}<kbd>{k}</kbd>{" "}{/each}</span>{/if}
  </button>
{/snippet}

{#snippet elsewhereItems()}
  <!-- Android's webview can't print by itself. -->
  {#if isDesktop()}{@render menuItem("reader-print", "Print or save as PDF", () => printConversation(), Printer, "", "Ctrl P")}{/if}
  {@render menuItem("reader-web", `Open in ${mail.webName} on the web`, () => mail.onTheWeb("open"), ExternalLink, "", "W")}
  {@render menuItem("reader-copy-link", `Copy ${mail.webName} link`, () => mail.onTheWeb("copy"), Link)}
{/snippet}

<!-- What applies to the conversation's future mail, and its sender's. -->
{#snippet senderItems()}
  {@render menuItem("reader-mute", muted ? "Unmute conversation" : "Mute conversation", () => mail.toggleMute(), BellOff, "", "M")}
  {#if sender}
    {@render menuItem("reader-block", blocked ? `Unblock ${sender}` : `Block ${sender}`, () => mail.toggleBlock(), Ban, "", "B")}
    {@render menuItem("reader-sender-images", senderImages ? `Don't always load images from ${sender}` : `Always load images from ${sender}`, () => mail.toggleSenderImages(), senderImages ? ImageOff : Image, "", "I")}
  {/if}
{/snippet}

<div class="flex h-full flex-col">
  <!-- Every keyboard action, also reachable by mouse. Tooltips show the shortcut. -->
  {#if layout.compact}
  <div data-testid="reader-toolbar" class="flex h-14 shrink-0 items-center gap-1 border-b border-ink-800 px-1">
    {@render action("reader-back", "Back to list", () => mail.back(), ArrowLeft)}
    <span class="ml-auto text-xs text-ink-500 tabular-nums">{mail.pinned ? "" : `${mail.selected + 1} of ${mail.threads.length}`}</span>
    {@render action("reader-prev", "Previous conversation", () => mail.move(-1), ChevronUp)}
    {@render action("reader-next", "Next conversation", () => mail.move(1), ChevronDown)}
  </div>
  {:else}
  <div data-testid="reader-toolbar" class="flex h-11 shrink-0 items-center gap-1 border-b border-ink-800 px-3">
    {#if inPane}
      {@render action("reader-expand", "Open full width (Enter)", () => mail.open(), Maximize2)}
    {:else}
      {@render action("reader-back", "Back to list (Esc)", () => mail.back(), ArrowLeft)}
    {/if}
    <span class="mx-1 h-5 w-px bg-ink-700"></span>
    {#if archiveBack}
      {@render action("reader-archive", "Move to Inbox (E)", () => mail.act(archiveAction), Inbox)}
    {:else}
      {@render action("reader-archive", "Archive (E)", () => mail.act(archiveAction), Archive)}
    {/if}
    {#if trashBack}
      {@render action("reader-trash", "Restore to Inbox (#)", () => mail.act("moveToInbox"), ArchiveRestore)}
    {:else}
      {@render action("reader-trash", "Delete (#)", () => mail.act("trash"), Trash2)}
    {/if}
    {#if notSpam}
      {@render action("reader-spam", "Not spam (!)", () => mail.act("notSpam"), ShieldCheck)}
    {:else}
      {@render action("reader-spam", "Spam (!)", () => mail.act("spam"), ShieldAlert)}
    {/if}
    {@render action("reader-move", gmail ? "Label or move (L)" : "Move to folder (L)", () => mail.startMove(), gmail ? Tag : FolderInput)}
    {@render action("reader-unread", "Mark as unread (U)", () => mail.act("markUnread"), Mail)}
    {@render action("reader-flag", flagged ? "Unflag (S)" : "Flag (S)", () => mail.toggleFlag(), Flag, flagged ? "text-warning" : "")}
    <span class="mx-1 h-5 w-px bg-ink-700"></span>
    {@render action("reader-reply", "Reply (R)", () => mail.respond("reply"), Reply)}
    {@render action("reader-reply-all", "Reply all (A)", () => mail.respond("replyAll"), ReplyAll)}
    {@render action("reader-forward", "Forward (F)", () => mail.respond("forward"), Forward)}
    <span class="relative inline-flex">
      {@render action("reader-more", "More actions", () => (more = !more), Ellipsis, more ? "text-ink-100" : "")}
      {#if more}
        <div role="presentation" onclick={() => (more = false)} class="fixed inset-0 z-10"></div>
        <div data-testid="reader-menu" role="menu" class="absolute top-full left-0 z-20 mt-1 w-80 overflow-hidden rounded-lg border border-ink-700 bg-ink-900 py-1 shadow-2xl">
          {@render menuItem("reader-meeting", "Schedule a meeting", () => mail.startMeeting(), CalendarPlus, "", "E")}
          {@render menuItem("reader-find", "Find in this conversation", () => find.start(), Search, "", "Ctrl F")}
          {@render elsewhereItems()}
          {@render senderItems()}
        </div>
      {/if}
    </span>
    <!-- Gives way to the buttons in a narrow pane. -->
    <span class="@container min-w-0 flex-1 text-right text-xs text-ink-500 tabular-nums">
      <span data-testid="reader-position" class="hidden truncate @min-[4rem]:block">{mail.pinned ? "From Recent Opens" : `${mail.selected + 1} of ${mail.threads.length}`}</span>
    </span>
    {@render action("reader-prev", "Previous conversation (K)", () => mail.move(-1), ChevronUp)}
    {@render action("reader-next", "Next conversation (J)", () => mail.move(1), ChevronDown)}
  </div>
  {/if}

{#if find.open}<FindBar />{/if}
<div bind:this={readerEl} data-testid="reader" data-conversation-id={mail.threadFor} ontouchstart={touchStart} ontouchend={touchEnd} role="document" class="min-h-0 flex-1 overflow-y-auto">
  <div class={["mx-auto max-w-4xl", layout.compact ? "px-2 py-4" : "px-8 py-6"]}>
    <h1 class={["font-semibold text-ink-100 select-text", layout.compact ? "mb-4 px-2 text-lg leading-snug" : "mb-5 text-xl"]}>{mail.current?.subject || "(no subject)"}</h1>
    {#if labels.length}
      <p data-testid="reader-labels" class={["-mt-2 mb-4 flex flex-wrap items-center gap-1.5", layout.compact && "px-2"]}>
        {#each labels as l (l.id)}<LabelChip label={l} onopen={() => mail.openFolder(l)} />{/each}
      </p>
    {/if}
    {#if mail.reminder || mail.current?.noReply}
      <p data-testid="reader-reminder" class={["-mt-3 mb-4 flex flex-wrap items-center gap-x-1.5 text-xs text-ink-500", layout.compact && "px-2"]}>
        <BellRing size={13} class="text-accent" />
        {#if mail.reminder}
          <span>Reminder {formatSendAt(mail.reminder.until)} if nobody replies.</span>
          <button data-testid="reader-reminder-remove" onclick={() => mail.remind(null, [mail.current!])} class="text-accent hover:underline">Remove</button>
        {:else}
          <span>Nobody has replied yet.</span>
        {/if}
      </p>
    {/if}
    {#if muted}
      <p data-testid="reader-muted" class={["-mt-3 mb-4 flex flex-wrap items-center gap-x-1.5 text-xs text-ink-500", layout.compact && "px-2"]}>
        <BellOff size={13} />
        <span>Muted. New replies skip your inbox.</span>
        <button data-testid="reader-unmute" onclick={() => mail.toggleMute()} class="text-accent hover:underline">Unmute</button>
      </p>
    {/if}
    {#if mail.invite}<InviteCard invite={mail.invite} />{/if}

    <div class="space-y-2">
      {#each mail.thread as m, i (m.id)}
        {@const open = mail.expanded.has(m.id)}
        {@const focused = m.id === mail.focusedId}
        <article data-testid="message" data-message-id={m.id} data-expanded={open} data-focused={focused} class={["overflow-hidden rounded-lg border bg-ink-900", focused ? "border-accent ring-1 ring-accent" : "border-ink-700"]}>
          <button data-testid="message-header" class="flex w-full items-baseline gap-3 px-4 py-2.5 text-left text-sm" onclick={() => mail.clickMessage(m.id)}>
            {#snippet sender()}
              <!-- With no name, this is the address. -->
              <span data-testid="message-from" class={["font-medium text-ink-100", !open ? "shrink-0" : m.fromName?.trim() && m.fromName.trim().toLowerCase() !== m.fromAddress?.toLowerCase() ? "max-w-full truncate" : "min-w-0 break-all"]}>{senderName(m.fromName, m.fromAddress)}</span>
              <!-- The name is whatever the sender typed; the address says who it's really from.
                   It wraps rather than being cut short: the end is the part that matters. -->
              {#if open && m.fromName?.trim() && m.fromAddress && m.fromName.trim().toLowerCase() !== m.fromAddress.toLowerCase()}
                <span data-testid="message-from-address" class="min-w-0 text-xs break-all text-ink-300">{m.fromAddress}</span>
              {/if}
              {#if meetingLabel(m)}
                {@const label = meetingLabel(m)!}
                <span data-testid="meeting-label" class="shrink-0 rounded px-1.5 text-[11px] font-medium {label.tone}">{label.text}</span>
              {:else if m.folderRole === "sentitems"}
                <span class="shrink-0 rounded bg-ink-800 px-1.5 text-[11px] text-ink-500">Sent</span>
              {/if}
              {#if m.isFlagged}<span class="shrink-0 text-xs text-warning" title="Flagged">●</span>{/if}
            {/snippet}
            {#if open}
              <span class="min-w-0 flex-1">
                <span class="flex flex-wrap items-baseline gap-x-2">{@render sender()}</span>
                <span data-testid="message-recipients" title={inFull(m)} class="mt-0.5 block truncate text-xs text-ink-500">
                  to {names(m.to)}{m.cc.length ? `, cc ${names(m.cc)}` : ""}
                </span>
              </span>
            {:else}
              {@render sender()}
              <span class="min-w-0 flex-1 truncate text-ink-500">{m.preview}</span>
            {/if}
            <span class="shrink-0 text-xs text-ink-500">{longDate(m.receivedAt)}</span>
          </button>
          {#if open}
            {#if mail.list?.messageId === m.id}
              <p data-testid="mailing-list" class="px-4 pb-1.5 text-xs text-ink-500">
                From a mailing list.
                <button data-testid="mailing-list-unsubscribe" onclick={() => mail.startUnsubscribe()} class="text-accent hover:underline">Unsubscribe</button>{#if !layout.compact}{" "}or press <kbd>U</kbd>{/if}.
              </p>
            {/if}
            {#if mail.isBlocked(m.fromAddress)}
              <p data-testid="message-blocked" class="px-4 pb-1.5 text-xs text-ink-500">
                You've blocked {m.fromAddress}: their mail goes to Junk.
                <button data-testid="message-unblock" onclick={() => mail.unblock(m.fromAddress!, mail.current?.accountId)} class="text-accent hover:underline">Unblock</button>
              </p>
            {/if}
            <div class={layout.compact ? "px-1 pb-1" : "px-2 pb-2"}><!-- The oldest message here repeats ones that aren't, and a forward brings others in: they show whole. --><MessageBody messageId={m.id} images={mail.loadsImages(m)} sender={mail.canTrustImages(m) ? m.fromAddress : null} {quotes} foldable={i > 0 && !isForward(m.subject)} /></div>
            {#if m.hasAttachments}<Attachments messageId={m.id} />{/if}
          {/if}
        </article>
      {/each}
    </div>
    <!-- A reply or forward drafted for this conversation (here or elsewhere), like Superhuman:
         under the messages; r (or a click) carries on with it. -->
    {#if threadDraft && !(mail.composerInline && mail.composer?.draftId === threadDraft.id)}
      <button
        data-testid="thread-draft"
        onclick={() => mail.openDraft(threadDraft)}
        class="mt-2 flex w-full items-baseline gap-3 rounded-lg border border-dashed border-danger/50 bg-ink-900 px-4 py-2.5 text-left text-sm hover:border-danger"
      >
        <span class="shrink-0 font-medium text-danger">Draft</span>
        <span class="min-w-0 flex-1 truncate text-ink-300">{threadDraft.draft.body.split("\n").find((l) => l.trim()) || "(nothing written yet)"}</span>
        <span class="shrink-0 text-xs text-ink-500"><kbd>R</kbd> to carry on</span>
      </button>
    {/if}
    <!-- Keyed: another composer replacing this one (f during a reply) starts fresh. -->
    {#if mail.composerInline}{#key mail.composer}<Composer inline />{/key}{/if}
  </div>
</div>
  {#if layout.compact}
    <!-- The actions a thumb reaches; the rest are under "more". -->
    <div data-testid="reader-actions" class="relative flex shrink-0 items-center justify-around border-t border-ink-800 bg-chrome px-2 py-1" style:padding-bottom="calc(0.25rem + var(--safe-bottom))">
      {#if archiveBack}
        {@render action("reader-archive", "Move to Inbox", () => mail.act(archiveAction), Inbox)}
      {:else}
        {@render action("reader-archive", "Archive", () => mail.act(archiveAction), Archive)}
      {/if}
      {#if trashBack}
        {@render action("reader-trash", "Restore to Inbox", () => mail.act("moveToInbox"), ArchiveRestore)}
      {:else}
        {@render action("reader-trash", "Delete", () => mail.act("trash"), Trash2)}
      {/if}
      {@render action("reader-snooze", "Snooze", () => mail.startSnooze(), AlarmClock)}
      {@render action("reader-reply", "Reply", () => mail.respond("reply"), Reply)}
      {@render action("reader-more", "More actions", () => (more = !more), Ellipsis, more ? "text-ink-100" : "")}
      {#if more}
        <div role="presentation" onclick={() => (more = false)} class="fixed inset-0 z-10"></div>
        <div data-testid="reader-menu" role="menu" class="absolute right-2 bottom-full z-20 mb-2 max-h-[70vh] w-72 overflow-y-auto rounded-xl border border-ink-700 bg-ink-900 py-1 shadow-2xl">
          {@render menuItem("reader-reply-all", "Reply all", () => mail.respond("replyAll"), ReplyAll)}
          {@render menuItem("reader-forward", "Forward", () => mail.respond("forward"), Forward)}
          {@render menuItem("reader-meeting", "Schedule a meeting", () => mail.startMeeting(), CalendarPlus)}
          {@render menuItem("reader-remind", "Remind me if no reply", () => mail.startRemind(), BellRing)}
          {@render menuItem("reader-move", gmail ? "Label or move" : "Move to folder", () => mail.startMove(), gmail ? Tag : FolderInput)}
          {@render menuItem("reader-flag", flagged ? "Unflag" : "Flag", () => mail.toggleFlag(), Flag, flagged ? "[&_svg]:text-warning" : "")}
          {@render menuItem("reader-unread", "Mark as unread", () => mail.act("markUnread"), Mail)}
          {#if notSpam}
            {@render menuItem("reader-spam", "Not spam", () => mail.act("notSpam"), ShieldCheck)}
          {:else}
            {@render menuItem("reader-spam", "Spam", () => mail.act("spam"), ShieldAlert)}
          {/if}
          {@render menuItem("reader-quotes", quotes ? "Hide quoted text" : "Show quoted text", () => mail.toggleQuotes(), TextQuote)}
          {#if !images}{@render menuItem("reader-images", "Load images", () => (mail.imagesFor = mail.threadFor), Image)}{/if}
          {@render menuItem("reader-find", "Find in this conversation", () => find.start(), Search)}
          {@render elsewhereItems()}
          {@render senderItems()}
        </div>
      {/if}
    </div>
  {/if}
</div>
