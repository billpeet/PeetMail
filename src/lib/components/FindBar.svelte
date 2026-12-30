<script lang="ts">
  // The box Ctrl+F opens over the conversation. Enter and Shift+Enter (or F3) go from match to
  // match, Esc closes it.
  import { onDestroy, untrack } from "svelte";
  import { ChevronDown, ChevronUp, X } from "@lucide/svelte";
  import { find } from "#lib/find.svelte.js";
  import { MOST } from "#lib/findText.js";
  import { mail } from "#lib/mail.svelte.js";
  import { layout } from "#lib/layout.svelte.js";

  let input: HTMLInputElement | undefined = $state();
  $effect(() => {
    void find.focusTick;
    input?.focus();
    input?.select();
  });

  // It's about the conversation it was opened on.
  const opened = mail.threadFor;
  $effect(() => {
    if (mail.threadFor !== opened) untrack(() => find.close());
  });
  // A reply that comes in meanwhile is looked in too.
  $effect(() => {
    void mail.thread;
    untrack(() => find.openNew());
  });
  onDestroy(() => find.close());

  const status = $derived(
    !find.query.trim() ? "" : find.count ? `${find.at + 1} of ${find.count >= MOST ? `${find.count}+` : find.count}` : find.loading ? "Searching…" : "No matches",
  );

  function keys(e: KeyboardEvent) {
    if (e.key === "Enter" || e.key === "F3") {
      e.preventDefault();
      if (!e.ctrlKey) find.step(e.shiftKey ? -1 : 1);
      e.stopPropagation();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      find.close();
    }
  }
</script>

<div data-testid="find-bar" role="search" class="flex shrink-0 items-center gap-1 border-b border-ink-800 bg-ink-900 px-3 py-1">
  <input
    bind:this={input}
    data-testid="find-input"
    aria-label="Find in this conversation"
    value={find.query}
    oninput={(e) => find.setQuery(e.currentTarget.value)}
    onkeydown={keys}
    placeholder="Find in this conversation"
    spellcheck="false"
    autocomplete="off"
    class={["min-w-0 flex-1 bg-transparent px-1 text-ink-100 outline-none select-text", layout.compact ? "py-2 text-base" : "text-sm"]}
  />
  <span data-testid="find-count" role="status" class={["shrink-0 px-1 text-xs tabular-nums", status === "No matches" ? "text-red-300" : "text-ink-500"]}>{status}</span>
  <button data-testid="find-prev" title="Previous match (Shift+Enter)" aria-label="Previous match" disabled={!find.count} onclick={() => find.step(-1)} class="icon-btn {layout.compact ? 'size-11' : ''} disabled:opacity-40"><ChevronUp size={17} /></button>
  <button data-testid="find-next" title="Next match (Enter)" aria-label="Next match" disabled={!find.count} onclick={() => find.step(1)} class="icon-btn {layout.compact ? 'size-11' : ''} disabled:opacity-40"><ChevronDown size={17} /></button>
  <button data-testid="find-close" title="Close (Esc)" aria-label="Close" onclick={() => find.close()} class="icon-btn {layout.compact ? 'size-11' : ''}"><X size={16} /></button>
</div>
