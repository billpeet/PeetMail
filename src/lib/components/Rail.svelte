<script lang="ts">
  // Slim left sidebar, like Superhuman's: the mailboxes (each across every account), then
  // the calendar and (on a desktop) chat, which opens its own window. Icons only; the tooltips name them and their keys.
  import { CalendarDays, Folder, Inbox, MessagesSquare, Tag } from "@lucide/svelte";
  import { mail } from "#lib/mail.svelte.js";
  import { MAILBOXES, type Mailbox } from "#lib/mailboxes.js";

  type Item = { id: string; label: string; key: string; Icon: typeof Inbox; go: () => void; active: boolean; dot?: boolean };

  const inMail = $derived(mail.view !== "calendar" && mail.search === null);
  const box = ({ id, label, key, Icon }: Mailbox): Item => ({
    id: `mailbox-${id}`,
    label,
    key,
    Icon,
    go: () => mail.goTo(id),
    active: inMail && mail.mailbox === id,
    dot: id === "inbox" && inboxUnread,
  });
  const inboxUnread = $derived(mail.splits.some((s) => s.unread > 0));

  const mailItems = $derived<Item[]>(MAILBOXES.map(box));
  /** Outlook's own folders and Gmail's labels, picked by name. */
  const folderItem = $derived<Item>({
    id: "folders",
    label: mail.shownFolder ? `${mail.shownFolder.label ? "Label" : "Folder"}: ${mail.shownFolder.name}` : (mail.foldersName ?? ""),
    key: "g l",
    Icon: mail.foldersName === "Labels" ? Tag : Folder,
    go: () => mail.pickFolder(),
    active: inMail && (mail.mailbox === "folder" || mail.mailbox === "label"),
  });
  const calendarItem = $derived<Item>({ id: "calendar", label: "Calendar", key: "2", Icon: CalendarDays, go: () => (mail.view = "calendar"), active: mail.view === "calendar" });
  const chatItem: Item = { id: "chat", label: "Chat", key: "3", Icon: MessagesSquare, go: () => mail.openChat(), active: false };
</script>

{#snippet button(it: Item)}
  <button
    data-testid="rail-{it.id}"
    data-active={it.active}
    aria-current={it.active ? "page" : undefined}
    title="{it.label} ({it.key})"
    aria-label={it.label}
    onclick={it.go}
    class={[
      "relative grid size-9 shrink-0 place-items-center rounded-lg transition-colors",
      it.active ? "bg-ink-800 text-ink-100" : "text-ink-500 hover:bg-ink-900 hover:text-ink-100",
    ]}
  >
    {#if it.active}<span class="absolute top-2 bottom-2 -left-1.5 w-0.5 rounded-full bg-accent"></span>{/if}
    <it.Icon size={18} />
    {#if it.dot}<span data-testid="rail-unread" class="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-accent"></span>{/if}
  </button>
{/snippet}

<nav data-testid="rail" aria-label="Mailboxes" class="flex w-12 shrink-0 flex-col items-center gap-1 overflow-y-auto border-r border-ink-800 bg-chrome py-3 [scrollbar-width:none]">
  {#each mailItems as it (it.id)}{@render button(it)}{/each}
  {#if mail.foldersName}{@render button(folderItem)}{/if}
  <span class="my-1 h-px w-6 shrink-0 bg-ink-800"></span>
  {@render button(calendarItem)}
  {#if mail.hasChat}{@render button(chatItem)}{/if}
</nav>
