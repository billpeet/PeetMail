<script lang="ts">
  import { AlarmClock, BellOff, CheckCheck, MessageSquarePlus, RefreshCw, Search } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { isEmptyDraft, SERVICES, type Chat, type View } from "#lib/chat.js";
  import { formatSendAt, listDate } from "#lib/format.js";
  import AccountDot from "./AccountDot.svelte";
  import Avatar from "./Avatar.svelte";
  import ChatAccounts from "./ChatAccounts.svelte";

  let { onsearch }: { onsearch: () => void } = $props();

  const views: { view: View; label: string; hint: string }[] = [
    { view: "inbox", label: "Inbox", hint: "Inbox (G I)" },
    { view: "done", label: "Done", hint: "Done (G E)" },
  ];
  const several = $derived(chat.shown.length > 1);
  /** Whether messages arrive by themselves; nothing to say for Teams without a sync server. */
  const lives = $derived(
    chat.live.flatMap(({ account, state, detail }) => {
      const text = {
        off: null,
        leaving: null,
        connecting: detail ?? SERVICES[account.provider].connecting,
        live: detail ?? "New messages show as they arrive",
        problem: account.provider === "teams" ? `New messages don't show by themselves right now. ${detail ?? ""}` : (detail ?? ""),
      }[state];
      return text === null ? [] : [{ account, state, detail, text: several ? `${chat.labelOf(account.id)}: ${text}` : text }];
    }),
  );
  const dot = $derived({ off: null, leaving: null, connecting: "bg-ink-500", live: "bg-tone-5", problem: "bg-tone-3" }[chat.liveState]);
  const unread = $derived(chat.inbox.filter((c) => c.unread).length);
  /** What's waiting in a chat from this side: something unsent, or unfinished. */
  function mine(c: Chat): { text: string; color: string } | null {
    if (chat.outbox.some((p) => p.chat === c.key && p.state === "failed")) return { text: "Not sent", color: "text-danger" };
    const d = chat.drafts[c.key];
    return d && !isEmptyDraft(d) && c.key !== chat.openKey ? { text: "Draft", color: "text-tone-3" } : null;
  }

  let list: HTMLElement | undefined = $state();
  $effect(() => {
    if (chat.cursorKey) list?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  });
</script>

<aside class="flex w-72 shrink-0 flex-col border-r border-ink-800">
  <div class="flex h-12 shrink-0 items-center gap-1 border-b border-ink-800 px-3">
    <button data-testid="chat-search" title="Search chats, people and messages (/ or Ctrl+K)" onclick={onsearch} class="flex min-w-0 flex-1 items-center gap-2 rounded-md bg-ink-900 px-2.5 py-1.5 text-left text-sm text-ink-500 hover:text-ink-100">
      <Search size={14} class="shrink-0" /><span class="flex-1">Search</span><kbd>/</kbd>
    </button>
    <button
      data-testid="chat-refresh"
      data-live={chat.liveState}
      title={[...lives.map((l) => l.text), "Check for new messages (Ctrl+R)"].filter(Boolean).join("\n")}
      aria-label="Check for new messages"
      onclick={() => chat.refresh()}
      class="icon-btn relative"
      ><RefreshCw size={15} class={chat.loading ? "animate-spin" : ""} />{#if dot}<span class={["absolute right-0.5 bottom-0.5 size-2 rounded-full border border-ink-950", dot]}></span>{/if}</button
    >
    <button data-testid="chat-new" title="New chat (C)" aria-label="New chat" onclick={() => (chat.overlay = "new")} class="icon-btn"><MessageSquarePlus size={17} /></button>
  </div>

  <div role="tablist" aria-label="Chats to show" class="flex h-10 shrink-0 items-stretch gap-4 border-b border-ink-800 px-3 text-sm">
    {#each views as v (v.view)}
      {@const on = chat.view === v.view}
      <button
        data-testid="chat-view-{v.view}"
        role="tab"
        aria-selected={on}
        title={v.hint}
        onclick={() => chat.setView(v.view)}
        class={["flex items-center gap-1.5 border-b-2", on ? "border-accent font-semibold text-ink-100" : "border-transparent text-ink-500 hover:text-ink-100"]}
      >
        {v.label}
        {#if v.view === "inbox" && unread}<span data-testid="chat-unread-count" class="rounded-full bg-accent px-1.5 text-[11px] leading-4 font-semibold text-chrome">{unread}</span>{/if}
      </button>
    {/each}
  </div>

  <div data-testid="chat-list" data-loaded={chat.listed} bind:this={list} role="listbox" aria-label="Chats" class="min-h-0 flex-1 overflow-y-auto">
    {#each chat.visible as c (c.key)}
      {@const waiting = mine(c)}
      <button
        data-testid="chat-row"
        data-chat-id={c.id}
        data-account-id={c.accountId}
        data-unread={c.unread}
        data-open={c.key === chat.openKey}
        data-done={c.done}
        role="option"
        aria-selected={c.key === chat.cursorKey}
        onclick={() => chat.openChat(c.key)}
        class={[
          "flex w-full items-center gap-3 border-l-2 px-3 py-2.5 text-left",
          c.key === chat.cursorKey ? "border-accent" : "border-transparent",
          c.key === chat.openKey ? "bg-ink-800" : "hover:bg-ink-900",
        ]}
      >
        <Avatar chat={c} />
        <span class="min-w-0 flex-1">
          <span class="flex items-baseline gap-2">
            {#if chat.connected.length > 1}<AccountDot id={c.accountId} />{/if}
            <span class={["min-w-0 flex-1 truncate text-sm", c.unread ? "font-semibold text-ink-100" : "text-ink-300"]}>{c.title}</span>
            {#if c.wakeAt !== null}
              {@const when = formatSendAt(new Date(c.wakeAt).toISOString())}
              <AlarmClock size={12} class="shrink-0 self-center text-tone-3" aria-label={c.done ? `Snoozed until ${when}` : "Back from a snooze"} />
            {/if}
            {#if c.muted}<BellOff size={12} class="shrink-0 self-center text-ink-500" aria-label="Muted" />{/if}
            <span class={["shrink-0 text-xs", c.unread ? "font-medium text-accent" : "text-ink-500"]}>{listDate(c.lastAt)}</span>
          </span>
          <span class="flex items-center gap-2">
            <span class={["min-w-0 flex-1 truncate text-xs", c.unread ? "text-ink-100" : "text-ink-500"]}>
              {#if c.done && c.wakeAt !== null}<span data-testid="chat-snoozed-until" class="font-medium text-tone-3">Until {formatSendAt(new Date(c.wakeAt).toISOString())}</span> · {/if}
              {#if waiting}<span class={["font-medium", waiting.color]}>{waiting.text}</span> · {/if}{c.previewMine ? "You: " : c.kind !== "oneOnOne" && c.previewFrom ? `${c.previewFrom.split(" ")[0]}: ` : ""}{c.preview}
            </span>
            {#if c.unread}<span class="size-2 shrink-0 rounded-full bg-accent"><span class="sr-only">Unread</span></span>{/if}
          </span>
        </span>
      </button>
    {:else}
      {#if chat.listed && !chat.errors.length}
        <div data-testid="chat-list-empty" class="px-4 py-10 text-center text-sm text-ink-500">
          {#if chat.view === "done"}Nothing in Done. Press <kbd>e</kbd> on a chat to put it here.
          {:else if chat.shownChats.length}<CheckCheck size={28} class="mx-auto mb-3 text-tone-5" /><p class="text-ink-300">All caught up</p>
          {:else}No chats yet. Press <kbd>c</kbd> to start one.{/if}
        </div>
      {:else if !chat.listed}
        <p class="px-4 py-6 text-sm text-ink-500">Loading…</p>
      {/if}
    {/each}
    {#if chat.moreChats}
      <button data-testid="chat-more" onclick={() => chat.loadMoreChats()} class="w-full px-3 py-3 text-xs text-ink-500 hover:text-ink-100">Load older chats</button>
    {/if}
  </div>

  {#each lives.filter((l) => l.state === "problem" || l.detail) as l (l.account.id)}
    <div data-testid="chat-live-{l.state === 'problem' ? 'problem' : 'detail'}" class="border-t border-ink-800 px-3 py-2 text-xs text-ink-500 select-text">
      <p>{l.text}</p>
      {#if l.state === "problem" && SERVICES[l.account.provider].phone}
        <button data-testid="chat-reconnect" onclick={() => chat.reconnect(l.account.id)} class="mt-1.5 font-medium text-accent hover:text-ink-100">Connect again</button>
      {/if}
    </div>
  {/each}
  <ChatAccounts />
</aside>
