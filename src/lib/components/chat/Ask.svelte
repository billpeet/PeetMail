<script lang="ts">
  // Asks before something that can't be undone. Esc leaves it (the keymap closes the overlay).
  import { onMount, type Snippet } from "svelte";
  import { chat } from "#lib/chat.svelte.js";

  let { testid, title, action, busy = false, onyes, children }: { testid: string; title: string; action: string; busy?: boolean; onyes: () => void; children: Snippet } = $props();

  let yes: HTMLButtonElement | undefined = $state();
  onMount(() => yes?.focus());
</script>

<div data-testid={testid} role="presentation" onclick={(e) => e.target === e.currentTarget && (chat.overlay = null)} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 grid place-items-center bg-black/60 p-6">
  <div role="alertdialog" aria-label={title} class="w-[400px] space-y-4 rounded-xl border border-ink-700 bg-ink-900 p-6 text-sm text-ink-300 shadow-2xl">
    <h2 class="text-base font-semibold text-ink-100">{title}</h2>
    {@render children()}
    <div class="flex justify-end gap-2">
      <button data-testid="{testid}-cancel" disabled={busy} onclick={() => (chat.overlay = null)} class="rounded-md px-3 py-1.5 text-ink-300 hover:text-ink-100 disabled:opacity-50">Cancel</button>
      <button data-testid="{testid}-yes" bind:this={yes} disabled={busy} onclick={onyes} class="rounded-md bg-accent px-4 py-1.5 font-medium text-ink-950 disabled:opacity-50">{action}</button>
    </div>
  </div>
</div>
