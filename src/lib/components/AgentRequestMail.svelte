<script lang="ts">
  // All of an email an agent asks you to send.
  import { Image, Paperclip, TriangleAlert } from "@lucide/svelte";
  import type { AgentMailCard, AgentRecipient } from "#lib/api.js";
  import { fileSize, formatSendAt, longDate } from "#lib/format.js";
  import Revealed from "./Revealed.svelte";

  let { card }: { card: AgentMailCard } = $props();

  const o = $derived(card.original);
  const reply = $derived(card.kind === "reply" || card.kind === "replyAll");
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
