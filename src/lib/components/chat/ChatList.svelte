<script lang="ts">
  import { MessageSquarePlus, RefreshCw } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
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
      if (e.key === "Enter") chat.openChat(first.id);
    } else if (e.key === "Escape") {
      e.preventDefault();
      chat.filter = "";
      filterInput?.blur();
    }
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

  <div data-testid="chat-list" data-loaded={chat.listed} bind:this={list} role="listbox" aria-label="Chats" class="min-h-0 flex-1 overflow-y-auto">
    {#each chat.visible as c (c.id)}
      <button
        data-testid="chat-row"
        data-chat-id={c.id}
        data-unread={c.unread}
        data-open={c.id === chat.openId}
        role="option"
        aria-selected={c.id === chat.cursorId}
        onclick={() => chat.openChat(c.id)}
        class={[
          "flex w-full items-center gap-3 border-l-2 px-3 py-2.5 text-left",
          c.id === chat.cursorId ? "border-accent" : "border-transparent",
          c.id === chat.openId ? "bg-ink-800" : "hover:bg-ink-900",
        ]}
      >
        <Avatar name={c.title} kind={c.kind} />
        <span class="min-w-0 flex-1">
          <span class="flex items-baseline gap-2">
            <span class={["min-w-0 flex-1 truncate text-sm", c.unread ? "font-semibold text-ink-100" : "text-ink-300"]}>{c.title}</span>
            <span class="shrink-0 text-xs text-ink-500">{listDate(c.lastAt)}</span>
          </span>
          <span class="flex items-center gap-2">
            <span class={["min-w-0 flex-1 truncate text-xs", c.unread ? "text-ink-100" : "text-ink-500"]}>
              {c.previewMine ? "You: " : c.kind !== "oneOnOne" && c.previewFrom ? `${c.previewFrom.split(" ")[0]}: ` : ""}{c.preview}
            </span>
            {#if c.unread}<span class="size-2 shrink-0 rounded-full bg-accent"><span class="sr-only">Unread</span></span>{/if}
          </span>
        </span>
      </button>
    {:else}
      {#if chat.listed && !chat.error}
        <p data-testid="chat-list-empty" class="px-4 py-6 text-sm text-ink-500">{chat.filter ? "No loaded chat matches." : "No chats yet. Press C to start one."}</p>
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
