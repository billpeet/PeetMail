<script lang="ts">
  // An agent asks you for something. You open the card: it doesn't come up by itself.
  import { Bot } from "@lucide/svelte";
  import { agentRequests } from "#lib/agentRequests.svelte.js";
  import { layout } from "#lib/layout.svelte.js";
  import Revealed from "./Revealed.svelte";

  const all = $derived(agentRequests.waiting);
  const first = $derived(all[0]);
</script>

{#snippet name(text: string)}<span class="font-medium text-ink-100"><Revealed {text} /></span>{/snippet}

{#if first}
  <div data-testid="agent-requests" data-count={all.length} role="status" class="flex shrink-0 items-center gap-3 border-b border-accent/40 bg-ink-900 px-4 py-2 text-sm text-ink-300">
    <Bot size={16} class="shrink-0 text-accent" />
    <span class="min-w-0 flex-1 truncate">
      {#if all.length > 1}
        Agents ask you {all.every((w) => w.what === "mail") ? `to send ${all.length} emails` : `for ${all.length} things`}
      {:else if first.what === "mail"}
        An agent asks you to send {@render name(first.subject || "(no subject)")} to <Revealed text={first.to[0] ?? ""} />{first.to.length > 1 ? ` and ${first.to.length - 1} more` : ""}
      {:else if first.act === "send"}
        An agent asks you to send a message to {@render name(first.chat)}: <Revealed text={first.text} />
      {:else if first.act === "react"}
        An agent asks you about a {first.text} reaction in {@render name(first.chat)}
      {:else}
        An agent asks you to mark {@render name(first.chat)} as read
      {/if}
    </span>
    <button data-testid="agent-requests-open" onclick={() => agentRequests.open()} class="shrink-0 rounded-md bg-accent px-3 py-1 font-medium text-ink-950">
      Look at {all.length > 1 ? "them" : "it"}{#if !layout.compact}<kbd class="ml-1.5">g</kbd> <kbd>r</kbd>{/if}
    </button>
  </div>
{/if}
