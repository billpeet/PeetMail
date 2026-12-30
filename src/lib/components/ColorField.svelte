<script lang="ts">
  // One colour: a swatch that opens the system's colour picker, and its #rrggbb to type.
  import { parseHex } from "#lib/themes.js";

  let { id, label, value, onchange, onreset }: { id: string; label: string; value: string; onchange: (hex: string) => void; onreset?: () => void } = $props();

  let typed = $state<string | null>(null);

  function type(text: string) {
    typed = text;
    const hex = /^#?[0-9a-f]{6}$/i.test(text.trim()) ? parseHex(text) : null;
    if (hex) onchange(hex);
  }
  /** Leaving the field: a short colour (#abc) counts now; anything unusable goes back. */
  function done() {
    const hex = typed === null ? null : parseHex(typed);
    typed = null;
    if (hex && hex !== value) onchange(hex);
  }
</script>

<div class="flex items-center justify-between gap-4 py-2.5">
  <span class="min-w-0 truncate text-sm text-ink-100">{label}</span>
  <span class="flex shrink-0 items-center gap-2">
    {#if onreset}<button type="button" data-testid="color-{id}-reset" onclick={onreset} class="text-xs text-ink-500 hover:text-ink-100">Automatic</button>{/if}
    <input type="color" aria-label="{label}: pick a colour" data-testid="color-{id}" {value} oninput={(e) => onchange(e.currentTarget.value)} class="h-7 w-9 cursor-pointer rounded border border-ink-700 bg-transparent p-0.5" />
    <input
      data-testid="color-{id}-hex"
      aria-label="{label}: colour code"
      value={typed ?? value}
      oninput={(e) => type(e.currentTarget.value)}
      onblur={done}
      onkeydown={(e) => e.key === "Enter" && (e.preventDefault(), done())}
      spellcheck="false"
      class="w-24 rounded-md border border-ink-700 bg-ink-950 px-2 py-1 font-mono text-xs text-ink-100 outline-none select-text focus:border-accent"
    />
  </span>
</div>
