<script lang="ts">
  // The accounts at the foot of the chat list: click one to hide its chats or show them again,
  // as in mail. Each says how many of its chats have something new, so hiding one doesn't let
  // a message go by unseen.
  import { Plus, TriangleAlert, Unplug } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { SERVICES, WORTH_ADDING } from "#lib/chat.js";

  const all = $derived(chat.accounts ?? []);
  const several = $derived(chat.connected.length > 1);
</script>

<div class="border-t border-ink-800 p-2 text-xs">
  {#if all.length > 1 || all.some((a) => a.provider !== "teams")}
    <ul aria-label="Accounts">
      {#each all as a (a.id)}
        {@const on = a.connected && chat.shown.some((x) => x.id === a.id)}
        {@const hidden = a.connected && !on}
        {@const service = SERVICES[a.provider].name}
        <li>
          <div class="flex items-center rounded-md text-ink-500 hover:text-ink-100">
          {#if a.connected}
            <button
              data-testid="chat-account"
              data-account-id={a.id}
              data-hidden={hidden}
              aria-pressed={on}
              disabled={!several}
              title={several ? `Click to ${hidden ? "show" : "hide"} these chats. A shows one account at a time` : undefined}
              onclick={() => chat.toggleAccount(a.id)}
              class="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
            >
              <span class={["size-2 shrink-0 rounded-full", hidden ? "border border-ink-500" : chat.dotOf(a.id)]}></span>
              <span class={["shrink-0 font-medium", hidden ? "line-through" : "text-ink-300"]}>{service}</span>
              <span class="min-w-0 flex-1">
                <span class={["block truncate", hidden && "line-through"]}>{a.name}</span>
                {#if a.bridged}<span data-testid="chat-account-bridged" class="block truncate text-[11px] text-ink-500">via chat bridge</span>{/if}
              </span>
              {#if hidden && chat.feeds[a.id]?.live.state === "problem"}<span title={chat.feeds[a.id].live.detail ?? undefined} class="text-warning"><TriangleAlert size={13} aria-label="Needs attention" /></span>{/if}
              {#if several && chat.unread[a.id]}<span data-testid="chat-account-unread" class={["rounded-full px-1.5 text-[11px] leading-4 font-semibold", hidden ? "bg-accent text-chrome" : "bg-ink-800 text-ink-300"]}>{chat.unread[a.id]}</span>{/if}
            </button>
          {:else}
            <button data-testid="chat-account" data-account-id={a.id} title="Connect this account's chats" onclick={() => chat.askConnect(a.id)} class="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left">
              <Plus size={13} class="-mx-0.5 shrink-0" /><span class="shrink-0 font-medium">{service}</span><span class="min-w-0 flex-1 truncate">{a.name}</span><span class="shrink-0">Connect</span>
            </button>
          {/if}
          {#if SERVICES[a.provider].phone}
            <button data-testid="chat-unlink" title="Unlink this phone" aria-label="Unlink {a.name}" onclick={() => chat.askUnlink(a.id)} class="icon-btn size-7"><Unplug size={13} /></button>
          {/if}
          </div>
          {#if a.bridgeable}
            <button data-testid="chat-use-bridge" onclick={() => chat.askBridge(a.id)} class="mb-1 ml-6 rounded-md text-left text-[11px] text-accent hover:underline">Use your chat bridge</button>
          {/if}
          {#if chat.older.some((o) => o.accountId === a.id && o.state === "offered" && o.messages + o.pictures >= WORTH_ADDING)}
            <button data-testid="chat-add-older" onclick={() => chat.askOlder(a.id)} class="mb-1 ml-6 rounded-md text-left text-[11px] text-accent hover:underline">Add this PC's older messages</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#each chat.unlinked as p (p)}
    <button data-testid="chat-link-{p}" onclick={() => chat.askLink(p)} class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-ink-500 hover:text-ink-100"><Plus size={13} />Add {SERVICES[p].name}</button>
  {/each}
</div>
