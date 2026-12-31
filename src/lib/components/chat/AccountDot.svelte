<script lang="ts">
  // Which account something belongs to, in the colour it has at the foot of the list.
  import { chat } from "#lib/chat.svelte.js";
  import type { AccountId } from "#lib/chat.js";

  let { id }: { id: AccountId } = $props();
</script>

<span data-testid="chat-account-dot" title={chat.labelOf(id)} class={["size-2 shrink-0 self-center rounded-full", chat.dotOf(id)]}><span class="sr-only">{chat.labelOf(id)}</span></span>
