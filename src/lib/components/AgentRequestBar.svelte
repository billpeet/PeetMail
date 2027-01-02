<script lang="ts">
  // An agent asks you to send something. You open the card: it doesn't come up by itself.
  import { Bot } from "@lucide/svelte";
  import { agentRequests } from "#lib/agentRequests.svelte.js";
  import { layout } from "#lib/layout.svelte.js";
  import Revealed from "./Revealed.svelte";

  const first = $derived(agentRequests.waiting[0]);
  const others = $derived(first ? first.to.length - 1 : 0);
</script>

{#if first}
  <div data-testid="agent-requests" data-count={agentRequests.waiting.length} role="status" class="flex shrink-0 items-center gap-3 border-b border-accent/40 bg-ink-900 px-4 py-2 text-sm text-ink-300">
    <Bot size={16} class="shrink-0 text-accent" />
    <span class="min-w-0 flex-1 truncate">
      {#if agentRequests.waiting.length > 1}
        Agents ask you to send {agentRequests.waiting.length} emails
      {:else}
        An agent asks you to send <span class="font-medium text-ink-100"><Revealed text={first.subject || "(no subject)"} /></span> to <Revealed text={first.to[0] ?? ""} />{others > 0 ? ` and ${others} more` : ""}
      {/if}
    </span>
    <button data-testid="agent-requests-open" onclick={() => agentRequests.open()} class="shrink-0 rounded-md bg-accent px-3 py-1 font-medium text-ink-950">
      Look at {agentRequests.waiting.length > 1 ? "them" : "it"}{#if !layout.compact}<kbd class="ml-1.5">g</kbd> <kbd>r</kbd>{/if}
    </button>
  </div>
{/if}
