<script lang="ts">
  import { Users, Video } from "@lucide/svelte";
  import { initials } from "#lib/chat.js";

  let { name, kind = "oneOnOne" }: { name: string; kind?: string } = $props();
</script>

<span aria-hidden="true" class="grid size-9 shrink-0 place-items-center rounded-full bg-ink-700 text-xs font-semibold text-ink-100">
  {#if kind === "meeting"}<Video size={16} />{:else if kind === "group"}<Users size={16} />{:else}{initials(name)}{/if}
</span>
