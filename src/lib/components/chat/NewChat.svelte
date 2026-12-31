<script lang="ts">
  import { onMount } from "svelte";
  import { X } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { serviceOf, type AccountId } from "#lib/chat.js";
  import { PeopleSearch, type Found } from "#lib/chatPeople.svelte.js";
  import AccountDot from "./AccountDot.svelte";

  let { onopen }: { onopen: () => void } = $props();

  let input: HTMLInputElement | undefined = $state();
  let query = $state("");
  let topic = $state("");
  let people = $state.raw<Found[]>([]);
  const search = new PeopleSearch();
  let choice = $state(0);
  /** Typed, but not looked up yet. */
  let typing = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Given up on: a chat that's still being made mustn't take over the window. */
  let closed = false;

  onMount(() => {
    input?.focus();
    return () => ((closed = true), clearTimeout(timer), search.clear());
  });

  /** Where the chat will be: the account of whoever was picked first. Until then, any on screen. */
  const accounts = $derived<AccountId[]>(people.length ? [people[0].accountId] : chat.shown.map((a) => a.id));
  const several = $derived(chat.connected.length > 1);
  const idOf = (p: Found) => `${p.accountId}/${p.id}`;
  const found = $derived(search.found.filter((p) => !people.some((x) => idOf(x) === idOf(p))));
  const looking = $derived(typing || search.waiting > 0);
  /** Whether more people can join whoever Enter would pick, or was picked. */
  const groups = $derived.by(() => {
    const at = people[0]?.accountId ?? found[choice]?.accountId ?? (accounts.length === 1 ? accounts[0] : null);
    return !at || serviceOf(at).groups;
  });
  const hint = $derived(accounts.length === 1 ? serviceOf(accounts[0]).newChatHint : "Name, address, or number with country code (+61…)");

  function oninput() {
    clearTimeout(timer);
    search.clear();
    error = null;
    choice = 0;
    typing = !!query.trim();
    if (typing) timer = setTimeout(look, 250);
  }
  function look() {
    typing = false;
    search.look(accounts, query);
  }

  function add(p: Found) {
    const more = serviceOf(p.accountId).groups;
    people = more ? [...people, p] : [p];
    query = "";
    clearTimeout(timer);
    typing = false;
    search.clear();
    choice = 0;
    input?.focus();
    // Nobody else to add: that was all there is to say.
    if (!more) start();
  }

  async function start() {
    if (busy || !people.length) return;
    busy = true;
    error = null;
    try {
      if (await chat.create(people[0].accountId, people, topic, () => !closed)) onopen();
    } catch (e) {
      error = String(e);
      // There's nobody to add to them: the next one typed takes their place.
      if (!serviceOf(people[0].accountId).groups) people = [];
    } finally {
      busy = false;
    }
  }

  let list: HTMLElement | undefined = $state();
  $effect(() => {
    void choice;
    list?.querySelector("[data-active=true]")?.scrollIntoView({ block: "nearest" });
  });

  function keys(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (!found.length) return;
      e.preventDefault();
      choice = (choice + (e.key === "ArrowDown" ? 1 : -1) + found.length) % found.length;
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (found[choice] && !e.ctrlKey) add(found[choice]);
      else if (!query.trim() || e.ctrlKey) start();
    } else if (e.key === "Backspace" && !query) {
      people = people.slice(0, -1);
    }
  }
</script>

<div data-testid="chat-new-dialog" role="presentation" onclick={(e) => e.target === e.currentTarget && (chat.overlay = null)} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[12vh]">
  <div role="dialog" aria-label="New chat" class="flex h-fit max-h-[76vh] w-[480px] flex-col overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <div class="flex flex-wrap items-center gap-1.5 border-b border-ink-800 px-4 py-2.5">
      {#each people as p (idOf(p))}
        <span data-testid="chat-new-person" class="flex items-center gap-1 rounded bg-ink-800 px-2 py-0.5 text-sm text-ink-100">
          {p.name}<button data-testid="chat-new-person-remove" aria-label="Remove {p.name}" onclick={() => (people = people.filter((x) => x !== p))} class="text-ink-500 hover:text-ink-100"><X size={12} /></button>
        </span>
      {/each}
      <input
        data-testid="chat-new-input"
        bind:this={input}
        bind:value={query}
        {oninput}
        onkeydown={keys}
        placeholder={people.length ? "Add someone else" : hint}
        aria-label="People"
        spellcheck="false"
        autocomplete="off"
        class="min-w-40 flex-1 bg-transparent py-1 text-sm text-ink-100 outline-none select-text"
      />
    </div>
    {#if people.length > 1}
      <input
        data-testid="chat-new-topic"
        bind:value={topic}
        onkeydown={(e) => e.key === "Enter" && !e.isComposing && start()}
        placeholder="Name this group (optional)"
        aria-label="Group name"
        class="w-full border-b border-ink-800 bg-transparent px-4 py-2.5 text-sm text-ink-100 outline-none select-text"
      />
    {/if}
    <ul bind:this={list} class="min-h-0 overflow-y-auto">
      {#each found as p, i (idOf(p))}
        <li>
          <button data-testid="chat-new-result" data-active={i === choice} onclick={() => add(p)} class={["flex w-full items-baseline gap-2 px-4 py-2 text-left text-sm", i === choice ? "bg-ink-800 text-ink-100" : "text-ink-300"]}>
            {p.name}<span class="min-w-0 flex-1 truncate text-xs text-ink-500">{p.email ?? ""}{p.guest ? " · guest" : ""}</span>
            {#if several}<span class="flex shrink-0 items-center gap-1.5 text-xs text-ink-500"><AccountDot id={p.accountId} /><span aria-hidden="true">{chat.labelOf(p.accountId)}</span></span>{/if}
          </button>
        </li>
      {/each}
    </ul>
    {#each error ? [error] : search.errors.map((e) => (accounts.length > 1 ? `${chat.labelOf(e.accountId)}: ${e.text}` : e.text)) as text}
      <p data-testid="chat-new-error" class="px-4 py-2 text-sm text-danger select-text">{text}</p>
    {/each}
    {#if error}{:else if looking}<p class="px-4 py-2 text-sm text-ink-500">Looking…</p>
    {:else if query.trim() && !found.length && !search.errors.length}<p class="px-4 py-2 text-sm text-ink-500">Nobody found.</p>{/if}
    <div class="flex items-center justify-between border-t border-ink-800 px-4 py-2 text-xs text-ink-500">
      <span><kbd>Enter</kbd> {(people.length && !query) || !groups ? "start" : "add"} · <kbd>Esc</kbd> cancel</span>
      <button data-testid="chat-new-start" disabled={!people.length || busy} onclick={start} class="rounded-md bg-accent px-3 py-1 font-medium text-ink-950 disabled:opacity-40">{busy ? "Starting…" : "Start chat"}</button>
    </div>
  </div>
</div>
