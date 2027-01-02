<script lang="ts">
  // Text with what wouldn't show in it named (reveal.ts).
  import { reveal } from "#lib/reveal.js";

  let { text }: { text: string } = $props();
</script>

{#each reveal(text) as p, i (i)}{#if p.odd}<mark data-testid="revealed" title="This doesn't show in the message" class="mx-0.5 rounded bg-warning-surface px-1 text-xs text-warning select-none">{p.text}</mark>{:else}{p.text}{/if}{/each}
