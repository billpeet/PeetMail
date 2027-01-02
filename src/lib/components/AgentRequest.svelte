<script lang="ts">
  // An email an agent asks you to send: all of it, with what would go along. Nothing is sent
  // until you say so here.
  import { onDestroy, onMount } from "svelte";
  import { Bot, ChevronLeft, ChevronRight, Image, Paperclip, TriangleAlert } from "@lucide/svelte";
  import { agentRequests as asks } from "#lib/agentRequests.svelte.js";
  import type { AgentRecipient } from "#lib/api.js";
  import { fileSize, formatSendAt, longDate } from "#lib/format.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import Revealed from "./Revealed.svelte";

  let panel: HTMLDivElement | undefined = $state();
  let page: HTMLDivElement | undefined = $state();

  const card = $derived(asks.card);
  const o = $derived(card?.original);
  const reply = $derived(card?.kind === "reply" || card?.kind === "replyAll");
  const title = $derived(reply ? "An agent asks you to send this reply" : card?.kind === "forward" ? "An agent asks you to send this forward" : "An agent asks you to send this email");
  const open = () => mail.overlay === "agentrequest";
  /** A key that's held down since before mustn't decide. */
  const once = (run: () => void) => (e: KeyboardEvent) => void (e.repeat || run());

  onMount(() => {
    // Not a button: Enter would press it.
    panel?.focus();
    return keymap.register([
      { id: "request.send", keys: "ctrl+Enter", label: "Send it", group: "Agents", when: () => open() && asks.canSend, run: once(() => asks.approve()) },
      { id: "request.edit", keys: "e", label: "Finish it yourself", group: "Agents", when: () => open() && !!card, run: once(() => asks.edit()) },
      { id: "request.decline", keys: "x", label: "Don't send it", group: "Agents", when: () => open() && !!card, run: once(() => asks.decline()) },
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

{#snippet people(label: string, all: AgentRecipient[], id: string)}
  {#if all.length}
    <dt class="pt-0.5 text-ink-500">{label}</dt>
    <dd data-testid="request-{id}" class="flex min-w-0 flex-wrap gap-x-3 gap-y-1">
      {#each all as r, i (i)}
        <span class="break-all text-ink-100">
          <Revealed text={r.address} />
          {#if r.neverWritten}<span data-testid="request-new" class="ml-1 text-xs whitespace-nowrap text-warning">you haven't written to them before</span>{/if}
          {#if r.added}<span data-testid="request-added" class="ml-1 text-xs whitespace-nowrap text-warning">isn't on the message this answers</span>{/if}
        </span>
      {/each}
    </dd>
  {/if}
{/snippet}

{#snippet warning(text: string, id: string)}
  <p data-testid={id} class="flex items-start gap-2 text-xs text-warning"><TriangleAlert size={14} class="mt-px shrink-0" /><span>{text}</span></p>
{/snippet}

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
        <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5">
          <dt class="text-ink-500">From</dt>
          <dd data-testid="request-from" class="min-w-0 break-all text-ink-100">{card.account}{#if card.shared}<span class="ml-2 text-xs text-ink-500">shared mailbox</span>{/if}</dd>
          {@render people("To", card.to, "to")}
          {@render people("Cc", card.cc, "cc")}
          {@render people("Bcc", card.bcc, "bcc")}
          <dt class="text-ink-500">Subject</dt>
          <dd data-testid="request-subject" class="min-w-0 font-medium break-words text-ink-100">{#if card.subject.trim()}<Revealed text={card.subject} />{:else}<span class="font-normal text-warning">No subject</span>{/if}</dd>
          {#if card.files.length}
            <dt class="text-ink-500">Files</dt>
            <dd data-testid="request-files" class="min-w-0 space-y-1">
              {#each card.files as f, i (i)}
                <div class="flex min-w-0 items-start gap-2 text-ink-100">
                  {#if f.picture}<Image size={14} class="mt-0.5 shrink-0 text-ink-500" />{:else}<Paperclip size={14} class="mt-0.5 shrink-0 text-ink-500" />{/if}
                  <span class="min-w-0 break-all"><Revealed text={f.name} /></span>
                  <span class="shrink-0 text-ink-500">{fileSize(f.size)}{f.picture ? ", picture in the text" : ""}{f.forwarded ? ", from the message below" : ""}</span>
                </div>
              {/each}
            </dd>
          {/if}
          {#if card.remindAt}
            <dt class="text-ink-500">Reminder</dt>
            <dd class="text-ink-100">{formatSendAt(card.remindAt)}, if nobody replies</dd>
          {/if}
        </dl>

        <div class="space-y-2">
          {#if card.hidden}{@render warning("This message has text in it that doesn't show. It isn't below. Edit it to see all of it.", "request-hidden")}{/if}
          {#if card.unsure}{@render warning("Some of this text may not show in the message.", "request-unsure")}{/if}
          <div data-testid="request-text" class="rounded-md border border-ink-700 bg-ink-950 px-4 py-3 leading-relaxed break-words whitespace-pre-wrap text-ink-100">{#if card.text.trim()}<Revealed text={card.text} />{:else}<span class="text-ink-500">No text of its own</span>{/if}</div>
        </div>

        {#if o}
          <section data-testid="request-original" class="space-y-2">
            <h3 class="text-xs text-ink-500">{reply ? "It answers this message, which goes along below it" : "It passes on this message, all of it"}</h3>
            <div class="rounded-md border border-ink-800 px-4 py-3 text-ink-300">
              <p class="break-words"><span class="font-medium text-ink-100"><Revealed text={o.from} /></span> <span class="text-ink-500">{longDate(o.at)}</span></p>
              {#if o.to.length}<p class="text-xs break-all text-ink-500">To <Revealed text={o.to.join(", ")} /></p>{/if}
              <p class="mt-1 font-medium break-words text-ink-100"><Revealed text={o.subject || "(no subject)"} /></p>
              {#if o.hidden}{@render warning("There's text in it that doesn't show. It goes along, and isn't here.", "request-original-hidden")}{/if}
              {#if o.unsure}{@render warning("Some of this text may not show in the message.", "request-original-unsure")}{/if}
              <div class="mt-2 leading-relaxed break-words whitespace-pre-wrap"><Revealed text={o.text} /></div>
            </div>
          </section>
        {/if}
      {:else if !asks.error}
        <p class="text-ink-500">Getting all of it…</p>
      {/if}
    </div>

    {#if asks.newer || card?.problem || asks.error}
      <div data-testid="request-problem" role="alert" class="flex items-center gap-3 border-t border-warning/40 bg-warning-surface px-5 py-2.5 text-sm text-ink-100">
        <span class="min-w-0 flex-1 break-words">{asks.newer ? "This message has changed since you opened it." : (asks.error ?? card?.problem)}</span>
        <button data-testid="request-again" onclick={() => asks.again()} class="shrink-0 rounded-md border border-ink-700 px-3 py-1 text-ink-100">{asks.newer ? "Show what it says now" : "Try again"}</button>
      </div>
    {/if}

    <div class="flex items-center gap-2 border-t border-ink-800 px-5 py-3 text-sm">
      <button data-testid="request-decline" disabled={!card || asks.busy} onclick={() => asks.decline()} class="rounded-md border border-ink-700 px-3 py-1.5 text-ink-300 hover:text-ink-100 disabled:opacity-50">Don't send <kbd class="ml-1">x</kbd></button>
      <button data-testid="request-edit" disabled={!card || asks.busy} onclick={() => asks.edit()} class="rounded-md border border-ink-700 px-3 py-1.5 text-ink-300 hover:text-ink-100 disabled:opacity-50">Edit <kbd class="ml-1">e</kbd></button>
      <span class="ml-auto text-xs text-ink-500"><kbd>Esc</kbd> later</span>
      <button data-testid="request-send" disabled={!asks.canSend} onclick={() => asks.approve()} class="rounded-md bg-accent px-3 py-1.5 font-medium text-ink-950 disabled:opacity-50">Send <kbd class="ml-1">Ctrl</kbd> <kbd>Enter</kbd></button>
    </div>
  </div>
</div>
