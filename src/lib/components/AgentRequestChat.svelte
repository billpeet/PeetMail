<script lang="ts">
  // What an agent asks you to do in a chat: a message to send, a reaction, or to mark it as read.
  import { TriangleAlert } from "@lucide/svelte";
  import type { AgentChatCard, AgentChatLine } from "#lib/api.js";
  import { serviceOf, type AccountId } from "#lib/chat.js";
  import { longDate } from "#lib/format.js";
  import Revealed from "./Revealed.svelte";

  let { card }: { card: AgentChatCard } = $props();

  const service = $derived(serviceOf(card.accountId as AccountId).name);
  const more = $derived(card.peopleCount - card.people.length);
  // Another chat can have that name too, so who's in it is always there.
  const people = $derived(card.people.map((p) => (p.address && p.address !== p.name ? `${p.name} <${p.address}>` : p.name)).join(", "));
</script>

{#snippet message(l: AgentChatLine)}
  {#if l.event}
    <p class="text-xs text-ink-500"><Revealed text={l.text} /></p>
  {:else}
    <div data-testid="request-line" data-unread={l.unread} class={["border-l-2 pl-3", l.unread ? "border-accent" : "border-ink-800"]}>
      <p class="text-xs break-words text-ink-500"><span class="font-medium text-ink-300"><Revealed text={l.from} /></span> {longDate(l.at)}{#if l.unread}<span class="ml-1.5 text-accent">new</span>{/if}</p>
      <div class="leading-relaxed break-words whitespace-pre-wrap"><Revealed text={l.text} /></div>
    </div>
  {/if}
{/snippet}

<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5">
  <dt class="text-ink-500">From</dt>
  <dd data-testid="request-from" class="min-w-0 break-all text-ink-100">{service} <span class="text-ink-500">{card.account}</span></dd>
  <dt class="text-ink-500">Chat</dt>
  <dd data-testid="request-chat" class="min-w-0 break-words text-ink-100">
    <span class="font-medium"><Revealed text={card.chat} /></span>
    {#if card.neverWritten && card.act !== "read"}<span data-testid="request-new" class="ml-1 text-xs whitespace-nowrap text-warning">you haven't written in it before</span>{/if}
  </dd>
  {#if card.group || people !== card.chat}
    <dt class="text-ink-500">{card.group ? `${card.peopleCount} ${card.peopleCount === 1 ? "person" : "people"}` : "Who"}</dt>
    <dd data-testid="request-people" class="min-w-0 break-words text-ink-300"><Revealed text={people} />{more > 0 ? ` and ${more} more` : ""}</dd>
  {/if}
</dl>

{#if card.act === "send"}
  <div data-testid="request-text" class="rounded-md border border-ink-700 bg-ink-950 px-4 py-3 leading-relaxed break-words whitespace-pre-wrap text-ink-100"><Revealed text={card.text ?? ""} /></div>
  <p class="text-xs text-ink-500">It goes at once: there's no Undo.</p>
{:else if card.act === "react"}
  <p data-testid="request-reaction" class="text-ink-100">
    <span class="mr-2 text-2xl"><Revealed text={card.emoji ?? ""} /></span>{card.on ? "goes on this message" : "comes off this message"}{#if card.insteadOf}, and your {card.insteadOf} comes off{/if}. People in the chat can see that.
  </p>
{:else}
  <p data-testid="request-read" class="text-ink-100">The people who wrote can see that you've read it, if their app and yours show that.</p>
{/if}

{#if card.about}
  <section data-testid="request-original" class="space-y-2">
    {#if card.act === "send"}<h3 class="text-xs text-ink-500">It answers this message</h3>{/if}
    <div class="text-ink-300">{@render message(card.about)}</div>
  </section>
{/if}

{#if card.recent.length}
  <section data-testid="request-recent" class="space-y-2 border-t border-ink-800 pt-3 text-ink-300">
    <h3 class="text-xs text-ink-500">{card.moreUnread ? "The last messages. There are more new ones before these" : "The last messages in the chat"}</h3>
    {#if card.writtenSince && card.act !== "react"}
      <p data-testid="request-since" class="flex items-start gap-2 text-xs text-warning"><TriangleAlert size={14} class="mt-px shrink-0" /><span>Somebody wrote in it after the agent had read it.</span></p>
    {/if}
    {#each card.recent as l, i (i)}{@render message(l)}{/each}
  </section>
{/if}
