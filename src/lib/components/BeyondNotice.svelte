<script lang="ts">
  // Over days the synced calendar doesn't reach: says they're being fetched, or that some of
  // what's on them may be missing, so an empty day isn't taken for a free one.
  import { CloudOff } from "@lucide/svelte";
  import type { Beyond } from "#lib/calendar.svelte.js";

  let { beyond, onretry }: { beyond: Beyond; onretry: () => void } = $props();
</script>

{#if beyond.failed.length}
  <div data-testid="calendar-beyond" data-state="failed" role="status" class="flex items-center gap-2 border-b border-ink-800 px-4 py-2 text-xs text-amber-300">
    <CloudOff size={14} class="shrink-0" />
    <span class="min-w-0 flex-1">Couldn't load events for {beyond.failed.join(", ")}, so some may be missing.</span>
    <button data-testid="calendar-beyond-retry" type="button" onclick={onretry} class="shrink-0 rounded-md px-2 py-0.5 text-ink-300 hover:bg-ink-800 hover:text-ink-100">Try again</button>
  </div>
{:else if beyond.loading}
  <div data-testid="calendar-beyond" data-state="loading" role="status" class="border-b border-ink-800 px-4 py-2 text-xs text-ink-500">Loading events…</div>
{/if}
