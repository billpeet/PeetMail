<script lang="ts">
  import { AlarmClock, ArrowDown, Bell, BellOff, Check, ExternalLink, Undo2 } from "@lucide/svelte";
  import { tick } from "svelte";
  import { api } from "#lib/api.js";
  import { chat } from "#lib/chat.svelte.js";
  import { dayLabel, rows, type Chat } from "#lib/chat.js";
  import { count } from "#lib/format.js";
  import AccountDot from "./AccountDot.svelte";
  import Avatar from "./Avatar.svelte";
  import ChatComposer from "./ChatComposer.svelte";
  import MessageBubble from "./MessageBubble.svelte";

  let { c, input = $bindable() }: { c: Chat; input?: HTMLTextAreaElement } = $props();

  let scroller: HTMLElement | undefined = $state();
  const list = $derived(rows(chat.messages, chat.newFrom));
  const people = $derived(c.members.map((m) => m.name).join(", "));

  const find = (id: string) => scroller?.querySelector(`[data-message-id="${CSS.escape(id)}"]`);
  $effect(() => {
    if (chat.messageId) show(find(chat.messageId));
  });

  /** Moves as little as it can, but gives a message from far away some company. */
  function show(el: Element | null | undefined) {
    if (!el || !scroller) return;
    const [box, view] = [el.getBoundingClientRect(), scroller.getBoundingClientRect()];
    const far = box.bottom < view.top - view.height / 2 || box.top > view.bottom + view.height / 2;
    el.scrollIntoView({ block: far ? "center" : "nearest" });
  }

  // Opens where reading stopped, when that's further up than fits.
  let placed = false;
  $effect(() => {
    if (placed || !chat.thread?.messages.length) return;
    placed = true;
    if (chat.messageId || chat.newFrom === null) return;
    tick().then(() => {
      const line = scroller?.querySelector("[data-new-line]");
      if (line && line.getBoundingClientRect().top < scroller!.getBoundingClientRect().top) line.scrollIntoView({ block: "start" });
    });
  });

  let back = $state(false);
  /** The last message there was at the bottom of the scroll. */
  let seen = $state<string | null>(null);
  const last = $derived(chat.messages.at(-1));
  $effect(() => {
    if (!back) seen = last?.id ?? null;
  });
  const below = $derived(back && !!last && !last.mine && last.id !== seen);
  export function latest() {
    chat.messageId = null;
    if (scroller) scroller.scrollTop = 0;
  }
  export function page(by: number) {
    scroller?.scrollBy({ top: by * (scroller.clientHeight - 60) });
  }

  function jump(id: string) {
    const el = find(id);
    if (!el) return chat.show({ text: "That message is further back. Scroll up to load it." });
    chat.messageId = id;
    el.scrollIntoView({ block: "center" });
  }

  // The scroller runs bottom up (flex-col-reverse): it starts at the newest message, stays
  // there as more arrive, and doesn't jump when older ones load above. scrollTop is negative.
  function onscroll() {
    back = !!scroller && scroller.scrollTop < -200;
    if (scroller && scroller.scrollHeight + scroller.scrollTop - scroller.clientHeight < 300) chat.loadOlder();
  }
</script>

<section data-testid="chat-thread" data-chat-id={c.id} class="flex min-h-0 min-w-0 flex-1 flex-col">
  <header class="flex h-12 shrink-0 items-center gap-3 border-b border-ink-800 px-5">
    <Avatar chat={c} size={28} />
    <h1 data-testid="chat-title" class="truncate text-[15px] font-semibold text-ink-100">{c.title}</h1>
    {#if c.kind !== "oneOnOne"}<span title={people} class="shrink-0 text-xs text-ink-500">{count(c.members.length + 1, "person", "people")}</span>{/if}
    {#if chat.connected.length > 1}<span data-testid="chat-service" class="flex min-w-0 shrink-[2] items-center gap-1.5 text-xs text-ink-500"><AccountDot id={c.accountId} /><span aria-hidden="true" class="truncate">{chat.labelOf(c.accountId)}</span></span>{/if}
    <button data-testid="chat-mute" title={c.muted ? "Muted. Hear from it again (M)" : "Mute (M)"} aria-label="Mute" aria-pressed={c.muted} onclick={() => chat.toggleMute(c)} class="icon-btn ml-auto">
      {#if c.muted}<BellOff size={16} />{:else}<Bell size={16} />{/if}
    </button>
    <button data-testid="chat-snooze" title="Snooze (H)" aria-label="Snooze" onclick={() => ((chat.cursorKey = c.key), (chat.overlay = "snooze"))} class="icon-btn"><AlarmClock size={16} /></button>
    <button data-testid="chat-toggle-done" title={c.done ? "Back to the inbox (E)" : "Done (E)"} aria-label={c.done ? "Back to the inbox" : "Done"} onclick={() => chat.toggleDone(c)} class="icon-btn">
      {#if c.done}<Undo2 size={16} />{:else}<Check size={17} />{/if}
    </button>
    {#if c.webUrl}
      <button data-testid="chat-open-teams" title="Open in {chat.service.name}" aria-label="Open in {chat.service.name}" onclick={() => api.openExternal(c.webUrl!)} class="icon-btn"><ExternalLink size={15} /></button>
    {/if}
  </header>

  <div data-testid="chat-messages" data-loaded={!!chat.thread} bind:this={scroller} {onscroll} class="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto">
    <div class="pb-4">
      {#if chat.thread?.more && chat.thread.messages.length}
        <button data-testid="chat-older" onclick={() => chat.loadOlder()} class="w-full py-3 text-xs text-ink-500 hover:text-ink-100">{chat.loadingOlder ? "Loading…" : "Load older messages"}</button>
      {/if}
      {#each list as row (row.key)}
        {#if row.kind === "day"}
          <div class="flex items-center gap-3 px-5 pt-4 text-xs text-ink-500"><span class="h-px flex-1 bg-ink-800"></span>{dayLabel(row.at)}<span class="h-px flex-1 bg-ink-800"></span></div>
        {:else if row.kind === "new"}
          <div data-testid="chat-new-line" data-new-line class="flex items-center gap-3 px-5 pt-4 text-xs font-medium text-tone-1"><span class="h-px flex-1 bg-tone-1/50"></span>New</div>
        {:else}
          <MessageBubble
            m={row.m}
            accountId={c.accountId}
            first={row.first}
            group={c.kind !== "oneOnOne"}
            onjump={jump}
            onquote={() => {
              chat.quote(row.m);
              input?.focus();
            }}
          />
        {/if}
      {:else}
        <p class="py-10 text-center text-sm text-ink-500">{chat.thread ? "No messages yet." : chat.errors.some((e) => e.accountId === c.accountId) ? "" : "Loading…"}</p>
      {/each}
    </div>
  </div>

  <div class="relative">
    {#if back}
      <button data-testid="chat-latest" data-below={below} title="Go to the latest message (G)" aria-label={below ? "Go to the new messages" : "Go to the latest message"} onclick={latest} class="absolute right-5 bottom-full mb-3 grid size-9 place-items-center rounded-full border border-ink-700 bg-ink-800 text-ink-100 shadow-lg hover:bg-ink-700"><ArrowDown size={16} />{#if below}<span class="absolute -top-0.5 -right-0.5 size-3 rounded-full border-2 border-ink-950 bg-accent"></span>{/if}</button>
    {/if}
    <ChatComposer {c} bind:input />
  </div>
</section>
