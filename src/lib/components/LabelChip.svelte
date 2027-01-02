<script lang="ts">
  // A Gmail label: its name, with a dot of the colour it has in Gmail. `onopen`: it's a button,
  // for its mail.
  import type { MailFolder } from "#lib/api.js";
  import { fullName } from "#lib/folders.js";

  let { label, onopen }: { label: MailFolder; onopen?: () => void } = $props();
  const look = "inline-flex max-w-40 shrink-0 items-center gap-1 self-center rounded border border-ink-700 bg-ink-900 px-1.5 py-px text-xs leading-4 font-normal text-ink-300";
</script>

{#snippet inside()}
  {#if label.color}<span style:background-color={label.color} class="size-2 shrink-0 rounded-full"></span>{/if}<span class="truncate">{label.name}</span>
{/snippet}

{#if onopen}
  <button data-testid="label-chip" title="Open {fullName(label)}" onclick={onopen} class={[look, "hover:bg-ink-800 hover:text-ink-100"]}>{@render inside()}</button>
{:else}
  <span data-testid="label-chip" title={fullName(label)} class={look}>{@render inside()}</span>
{/if}
