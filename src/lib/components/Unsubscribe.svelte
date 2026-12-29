<script lang="ts">
  // Unsubscribe (U): says how PeetMail will leave the mailing list, and does it on Enter.
  // The list's sender chose the address, so it always asks first.
  import { onMount } from "svelte";
  import { MailX } from "@lucide/svelte";
  import type { UnsubscribeWay } from "#lib/api.js";
  import { mail } from "#lib/mail.svelte.js";
  import { unsubscribeMail } from "#lib/mailto.js";

  let { list, way, address, onclose }: { list: string; way: UnsubscribeWay; address: string; onclose: () => void } = $props();

  let button: HTMLButtonElement | undefined = $state();
  const host = $derived(way.kind === "mail" ? "" : new URL(way.url).host);
  const email = $derived(way.kind === "mail" ? unsubscribeMail(way.url) : null);
  onMount(() => button?.focus());
</script>

<div
  data-testid="unsubscribe"
  data-kind={way.kind}
  onclick={(e) => e.target === e.currentTarget && onclose()}
  role="presentation"
  class="dialog-backdrop fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[15vh]"
>
  <div role="alertdialog" aria-label="Unsubscribe" class="dialog-sheet h-fit w-[460px] max-w-full overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <div class="flex items-center gap-3 border-b border-ink-800 px-4 py-3 text-sm font-semibold text-ink-100">
      <MailX size={18} class="shrink-0 text-accent" />
      <span class="min-w-0 truncate">Unsubscribe from {list}?</span>
    </div>
    <div class="space-y-2 px-4 py-3 text-sm text-ink-300">
      <p data-testid="unsubscribe-how" class="break-words">
        {#if way.kind === "oneClick"}
          PeetMail asks <b class="font-medium text-ink-100">{host}</b> to take {address} off the list.
        {:else if email}
          PeetMail sends an email from {address} to <b class="font-medium text-ink-100">{email.to}</b>, in the list's own words:
        {:else}
          This list has a page for it. PeetMail opens <b class="font-medium text-ink-100">{host}</b> in your browser.
        {/if}
      </p>
      {#if email}
        <div data-testid="unsubscribe-email" class="max-h-40 overflow-y-auto rounded-md border border-ink-800 bg-ink-950 px-3 py-2 text-xs select-text">
          <p class="font-medium break-words text-ink-100">{email.subject}</p>
          <p class="mt-1 break-words whitespace-pre-wrap">{email.body}</p>
        </div>
      {/if}
      <p class="text-xs text-ink-500">Don't know this sender? Mark it as spam instead (<kbd>!</kbd>): unsubscribing tells them someone reads your mail.</p>
    </div>
    <div class="flex items-center justify-end gap-2 border-t border-ink-800 px-4 py-2.5 text-sm">
      <button data-testid="unsubscribe-cancel" onclick={onclose} class="rounded-md border border-ink-700 px-3 py-1.5 text-ink-300 hover:text-ink-100">Cancel</button>
      <button data-testid="unsubscribe-confirm" bind:this={button} onclick={() => mail.unsubscribe()} class="rounded-md bg-accent px-3 py-1.5 font-medium text-ink-950">
        {way.kind === "page" ? "Open page" : "Unsubscribe"}
      </button>
    </div>
  </div>
</div>
