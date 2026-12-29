<script lang="ts">
  import { CheckCheck, MessageSquarePlus, RefreshCw } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { isEmptyDraft, type Chat, type View } from "#lib/chat.js";
  import { listDate } from "#lib/format.js";
  import Avatar from "./Avatar.svelte";

  let { filterInput = $bindable() }: { filterInput?: HTMLInputElement } = $props();

  function keys(e: KeyboardEvent) {
    if (e.key === "Enter" || e.key === "ArrowDown") {
      e.preventDefault();
      filterInput?.blur();
      const first = chat.visible[0];
      if (!first) return;
      chat.cursorId = first.id;
      if (e.key === "Enter") chat.goTo(first.id);
    } else if (e.key === "Escape") {
      e.preventDefault();
      chat.filter = "";
      filterInput?.blur();
    }
  }

  const views: { view: View; label: string; hint: string }[] = [
    { view: "inbox", label: "Inbox", hint: "Inbox (G I)" },
    { view: "done", label: "Done", hint: "Done (G E)" },
  ];
  const unread = $derived(chat.inbox.filter((c) => c.unread).length);
  /** What's waiting in a chat from this side: something unsent, or unfinished. */
  function mine(c: Chat): { text: string; color: string } | null {
    if (chat.outbox.some((p) => p.chatId === c.id && p.state === "failed")) return { text: "Not sent", color: "text-red-300" };
    const d = chat.drafts[c.id];
    return d && !isEmptyDraft(d) && c.id !== chat.openId ? { text: "Draft", color: "text-tone-3" } : null;
  }

  let list: HTMLElement | undefined = $state();
  $effect(() => {
    if (chat.cursorId) list?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  });
</script>

<aside class="flex w-72 shrink-0 flex-col border-r border-ink-800">
  <div class="flex h-12 shrink-0 items-center gap-1 border-b border-ink-800 px-3">
    <input
      data-testid="chat-filter"
      bind:this={filterInput}
      bind:value={chat.filter}
      onkeydown={keys}
      placeholder="Find a chat (/)"
      aria-label="Find a chat"
      spellcheck="false"
      autocomplete="off"
      class="min-w-0 flex-1 bg-transparent text-sm text-ink-100 outline-none select-text"
    />
    <button data-testid="chat-refresh" title="Check for new messages (Ctrl+R)" aria-label="Check for new messages" onclick={() => chat.refresh()} class="icon-btn"
      ><RefreshCw size={15} class={chat.loading ? "animate-spin" : ""} /></button
    >
    <button data-testid="chat-new" title="New chat (C)" aria-label="New chat" onclick={() => (chat.overlay = "new")} class="icon-btn"><MessageSquarePlus size={17} /></button>
  </div>

  <div role="tablist" aria-label="Chats to show" class={["flex h-10 shrink-0 items-stretch gap-4 border-b border-ink-800 px-3 text-sm", chat.filter.trim() && "opacity-40"]}>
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
    {#each chat.visible as c (c.id)}
      {@const waiting = mine(c)}
      <button
        data-testid="chat-row"
        data-chat-id={c.id}
        data-unread={c.unread}
        data-open={c.id === chat.openId}
        data-done={c.done}
        role="option"
        aria-selected={c.id === chat.cursorId}
        onclick={() => chat.openChat(c.id)}
        class={[
          "flex w-full items-center gap-3 border-l-2 px-3 py-2.5 text-left",
          c.id === chat.cursorId ? "border-accent" : "border-transparent",
          c.id === chat.openId ? "bg-ink-800" : "hover:bg-ink-900",
        ]}
      >
        <Avatar chat={c} />
        <span class="min-w-0 flex-1">
          <span class="flex items-baseline gap-2">
            <span class={["min-w-0 flex-1 truncate text-sm", c.unread ? "font-semibold text-ink-100" : "text-ink-300"]}>{c.title}</span>
            <span class={["shrink-0 text-xs", c.unread ? "font-medium text-accent" : "text-ink-500"]}>{listDate(c.lastAt)}</span>
          </span>
          <span class="flex items-center gap-2">
            <span class={["min-w-0 flex-1 truncate text-xs", c.unread ? "text-ink-100" : "text-ink-500"]}>
              {#if waiting}<span class={["font-medium", waiting.color]}>{waiting.text}</span> · {/if}{c.previewMine ? "You: " : c.kind !== "oneOnOne" && c.previewFrom ? `${c.previewFrom.split(" ")[0]}: ` : ""}{c.preview}
            </span>
            {#if c.unread}<span class="size-2 shrink-0 rounded-full bg-accent"><span class="sr-only">Unread</span></span>{/if}
          </span>
        </span>
      </button>
    {:else}
      {#if chat.listed && !chat.error}
        <div data-testid="chat-list-empty" class="px-4 py-10 text-center text-sm text-ink-500">
          {#if chat.filter}No chat here matches.
          {:else if chat.view === "done"}Nothing in Done. Press <kbd>e</kbd> on a chat to put it here.
          {:else if chat.chats.length}<CheckCheck size={28} class="mx-auto mb-3 text-tone-5" /><p class="text-ink-300">All caught up</p>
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

  {#if (chat.accounts?.length ?? 0) > 1}
    <select
      data-testid="chat-account"
      aria-label="Account"
      value={chat.accountId}
      onchange={(e) => chat.switchAccount(Number(e.currentTarget.value))}
      class="m-2 rounded-md border border-ink-700 bg-ink-900 px-2 py-1.5 text-xs text-ink-300"
    >
      {#each chat.accounts ?? [] as a (a.id)}<option value={a.id}>{a.email}</option>{/each}
    </select>
  {/if}
</aside>
