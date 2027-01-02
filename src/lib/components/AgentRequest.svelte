<script lang="ts">
  // Something an agent asks you to send, or do in a chat: all of it, with what would go along.
  // Nothing is done until you say so here.
  import { onDestroy, onMount } from "svelte";
  import { Bot, ChevronLeft, ChevronRight } from "@lucide/svelte";
  import { agentRequests as asks } from "#lib/agentRequests.svelte.js";
  import type { AgentCard } from "#lib/api.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import AgentRequestChat from "./AgentRequestChat.svelte";
  import AgentRequestMail from "./AgentRequestMail.svelte";

  let panel: HTMLDivElement | undefined = $state();
  let page: HTMLDivElement | undefined = $state();

  const card = $derived(asks.card);
  /** What it asks for, and what saying yes is called. */
  function asked(c: AgentCard | null): { title: string; yes: string } {
    if (c?.what !== "chat") return { title: `An agent asks you to send this ${c?.kind === "forward" ? "forward" : c && c.kind !== "new" ? "reply" : "email"}`, yes: "Send" };
    if (c.act === "send") return { title: "An agent asks you to send this message", yes: "Send" };
    if (c.act === "read") return { title: "An agent asks you to mark this chat as read", yes: "Mark as read" };
    return c.on ? { title: "An agent asks you to react to this message", yes: "React" } : { title: "An agent asks you to take your reaction off", yes: "Take it off" };
  }
  const { title, yes } = $derived(asked(card));
  const no = $derived(yes === "Send" ? "Don't send" : "Don't");
  const open = () => mail.overlay === "agentrequest";
  /** A key that's held down since before mustn't decide. */
  const once = (run: () => void) => (e: KeyboardEvent) => void (e.repeat || run());

  onMount(() => {
    // Not a button: Enter would press it.
    panel?.focus();
    return keymap.register([
      { id: "request.send", keys: "ctrl+Enter", label: "Send it, or do what it asks", group: "Agents", when: () => open() && asks.canSend, run: once(() => asks.approve()) },
      { id: "request.edit", keys: "e", label: "Finish it yourself", group: "Agents", when: () => open() && asks.canEdit, run: once(() => asks.edit()) },
      { id: "request.decline", keys: "x", label: "Don't send or do it", group: "Agents", when: () => open() && !!card, run: once(() => asks.decline()) },
      { id: "request.next", keys: "j", label: "Next one", group: "Agents", when: () => open() && asks.place < asks.waiting.length - 1, run: () => asks.move(1) },
      { id: "request.previous", keys: "k", label: "Previous one", group: "Agents", when: () => open() && asks.place > 0, run: () => asks.move(-1) },
      { id: "request.down", keys: "Space", label: "Scroll down", group: "Agents", when: open, run: () => page?.scrollBy({ top: page.clientHeight * 0.85 }) },
    ]);
  });
  onDestroy(() => asks.closed());

  // Another one starts at its top.
  $effect(() => {
    void asks.id;
    page?.scrollTo({ top: 0 });
  });
</script>

<div data-testid="agent-request" data-id={asks.id} onclick={(e) => e.target === e.currentTarget && (mail.overlay = null)} role="presentation" class="dialog-backdrop fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 grid place-items-center bg-black/60">
  <div bind:this={panel} role="dialog" aria-modal="true" aria-label={title} tabindex="-1" class="dialog-panel flex max-h-[88vh] w-[min(720px,94vw)] flex-col overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl outline-none">
    <div class="flex items-center gap-3 border-b border-ink-800 px-5 py-3">
      <Bot size={18} class="shrink-0 text-accent" />
      <h2 class="min-w-0 flex-1 truncate text-sm font-semibold text-ink-100">{title}</h2>
      {#if asks.waiting.length > 1}
        <span data-testid="request-place" class="flex shrink-0 items-center gap-1 text-xs text-ink-500">
          <button data-testid="request-previous" aria-label="Previous one" title="Previous one (k)" disabled={asks.place <= 0} onclick={() => asks.move(-1)} class="icon-btn size-6 disabled:opacity-40"><ChevronLeft size={15} /></button>
          {asks.place + 1} of {asks.waiting.length}
          <button data-testid="request-next" aria-label="Next one" title="Next one (j)" disabled={asks.place >= asks.waiting.length - 1} onclick={() => asks.move(1)} class="icon-btn size-6 disabled:opacity-40"><ChevronRight size={15} /></button>
        </span>
      {/if}
    </div>

    <div bind:this={page} data-testid="request-page" data-loaded={!!card} class="min-h-40 flex-1 space-y-4 overflow-y-auto px-5 py-4 text-sm select-text">
      {#if card}
        {#if card.what === "mail"}<AgentRequestMail {card} />{:else}<AgentRequestChat {card} />{/if}
      {:else if !asks.error}
        <p class="text-ink-500">Getting all of it…</p>
      {/if}
    </div>

    {#if asks.newer || card?.problem || asks.error}
      <div data-testid="request-problem" role="alert" class="flex items-center gap-3 border-t border-warning/40 bg-warning-surface px-5 py-2.5 text-sm text-ink-100">
        <span class="min-w-0 flex-1 break-words">{asks.newer ? "This has changed since you opened it." : (asks.error ?? card?.problem)}</span>
        <button data-testid="request-again" onclick={() => asks.again()} class="shrink-0 rounded-md border border-ink-700 px-3 py-1 text-ink-100">{asks.newer ? "Show what it says now" : "Try again"}</button>
      </div>
    {/if}

    <div class="flex items-center gap-2 border-t border-ink-800 px-5 py-3 text-sm">
      <button data-testid="request-decline" disabled={!card || asks.busy} onclick={() => asks.decline()} class="rounded-md border border-ink-700 px-3 py-1.5 text-ink-300 hover:text-ink-100 disabled:opacity-50">{no} <kbd class="ml-1">x</kbd></button>
      {#if card?.what !== "chat" || card.act === "send"}<button data-testid="request-edit" disabled={!card || asks.busy} onclick={() => asks.edit()} class="rounded-md border border-ink-700 px-3 py-1.5 text-ink-300 hover:text-ink-100 disabled:opacity-50">Edit <kbd class="ml-1">e</kbd></button>{/if}
      <span class="ml-auto text-xs text-ink-500"><kbd>Esc</kbd> later</span>
      <button data-testid="request-send" disabled={!asks.canSend} onclick={() => asks.approve()} class="rounded-md bg-accent px-3 py-1.5 font-medium text-ink-950 disabled:opacity-50">{yes} <kbd class="ml-1">Ctrl</kbd> <kbd>Enter</kbd></button>
    </div>
  </div>
</div>
