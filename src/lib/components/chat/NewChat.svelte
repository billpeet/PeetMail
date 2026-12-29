<script lang="ts">
  import { onMount } from "svelte";
  import { X } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { chatApi, type Person } from "#lib/chat.js";
  import { latestOnly, STALE } from "#lib/latest.js";

  let { onopen }: { onopen: () => void } = $props();

  let input: HTMLInputElement | undefined = $state();
  let query = $state("");
  let topic = $state("");
  let people = $state<Person[]>([]);
  let found = $state<Person[]>([]);
  let choice = $state(0);
  let looking = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;

  onMount(() => {
    input?.focus();
    return () => clearTimeout(timer);
  });

  const search = latestOnly(chatApi.people);
  function oninput() {
    clearTimeout(timer);
    search.cancel();
    found = [];
    error = null;
    looking = !!query.trim();
    if (looking) timer = setTimeout(look, 250);
  }
  async function look() {
    try {
      const r = await search(chat.accountId!, query);
      if (r === STALE) return;
      found = r.filter((p) => !people.some((x) => x.id === p.id));
      choice = 0;
    } catch (e) {
      error = String(e);
    }
    looking = false;
  }

  function add(p: Person) {
    people = [...people, p];
    query = "";
    found = [];
    input?.focus();
  }

  async function start() {
    if (busy || !people.length) return;
    busy = true;
    error = null;
    try {
      await chat.create(people, topic);
      onopen();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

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
  <div role="dialog" aria-label="New chat" class="h-fit w-[480px] overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <div class="flex flex-wrap items-center gap-1.5 border-b border-ink-800 px-4 py-2.5">
      {#each people as p (p.id)}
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
        placeholder={people.length ? "Add someone else" : "Name or address of someone in your organisation"}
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
    <ul>
      {#each found as p, i (p.id)}
        <li>
          <button data-testid="chat-new-result" onclick={() => add(p)} class={["flex w-full items-baseline gap-2 px-4 py-2 text-left text-sm", i === choice ? "bg-ink-800 text-ink-100" : "text-ink-300"]}>
            {p.name}<span class="truncate text-xs text-ink-500">{p.email ?? ""}{p.guest ? " · guest" : ""}</span>
          </button>
        </li>
      {/each}
    </ul>
    {#if error}<p data-testid="chat-new-error" class="px-4 py-2 text-sm text-red-300 select-text">{error}</p>
    {:else if looking}<p class="px-4 py-2 text-sm text-ink-500">Looking…</p>
    {:else if query.trim() && !found.length}<p class="px-4 py-2 text-sm text-ink-500">Nobody found.</p>{/if}
    <div class="flex items-center justify-between border-t border-ink-800 px-4 py-2 text-xs text-ink-500">
      <span><kbd>Enter</kbd> {people.length && !query ? "start" : "add"} · <kbd>Esc</kbd> cancel</span>
      <button data-testid="chat-new-start" disabled={!people.length || busy} onclick={start} class="rounded-md bg-accent px-3 py-1 font-medium text-ink-950 disabled:opacity-40">{busy ? "Starting…" : "Start chat"}</button>
    </div>
  </div>
</div>
