<script lang="ts">
  // Ctrl+K: any chat, anyone in the organisation, or any command, from one box. Chats come
  // from disk as you type; people without one are looked up a moment later.
  import { onMount } from "svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { chatApi, filterChats, type Chat, type Person } from "#lib/chat.js";
  import { score } from "#lib/fuzzy.js";
  import { displayKeys, type Binding } from "#lib/keys.svelte.js";
  import { latestOnly, STALE } from "#lib/latest.js";
  import Avatar from "./Avatar.svelte";

  /** `active`: the bindings that could run on the screen this opened over. */
  let { active: runnable, onopen }: { active: Binding[]; onopen: () => void } = $props();

  let query = $state("");
  let active = $state(0);
  let people = $state.raw<Person[]>([]);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let input: HTMLInputElement | undefined = $state();
  let timer: ReturnType<typeof setTimeout> | undefined;

  // An action with two keys shows once.
  const commands = $derived(runnable.filter((b, i) => b.id !== "chat.jump" && runnable.findIndex((o) => o.label === b.label) === i));

  type Item = { key: string; kind: "chat"; c: Chat } | { key: string; kind: "person"; p: Person } | { key: string; kind: "command"; b: Binding };

  const q = $derived(query.trim());
  const items = $derived.by<Item[]>(() => {
    const direct = new Set(chat.chats.filter((c) => c.kind === "oneOnOne").map((c) => c.members[0]?.id));
    // A chat with just that person before groups they're in.
    const chats = filterChats(chat.chats, q).toSorted((a, b) => (q ? Number(b.kind === "oneOnOne") - Number(a.kind === "oneOnOne") : 0));
    return [
      ...chats.slice(0, 6).map((c) => ({ key: c.id, kind: "chat" as const, c })),
      ...people.filter((p) => !direct.has(p.id)).slice(0, 5).map((p) => ({ key: `p-${p.id}`, kind: "person" as const, p })),
      ...commands
        .map((b) => ({ b, s: score(b.label, q) }))
        .filter((r) => r.s > 50 || !q)
        .sort((a, z) => z.s - a.s)
        .slice(0, q ? 6 : commands.length)
        .map(({ b }) => ({ key: b.id, kind: "command" as const, b })),
    ];
  });

  const search = latestOnly(chatApi.people);
  function oninput() {
    active = 0;
    error = null;
    people = [];
    clearTimeout(timer);
    search.cancel();
    if (q.length > 1) timer = setTimeout(look, 250);
  }
  async function look() {
    try {
      const r = await search(chat.accountId!, q);
      if (r !== STALE) people = r;
    } catch {
      // Chats and commands still work; New chat says what's wrong with the lookup.
    }
  }

  async function run(item: Item | undefined) {
    if (!item || busy) return;
    if (item.kind === "command") {
      chat.overlay = null;
      item.b.run(new KeyboardEvent("keydown"));
    } else if (item.kind === "chat") {
      chat.goTo(item.c.id);
      onopen();
    } else {
      busy = true;
      try {
        await chat.create([item.p], null);
        onopen();
      } catch (e) {
        error = String(e);
      }
      busy = false;
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === "ArrowDown") active = Math.min(active + 1, items.length - 1);
    else if (e.key === "ArrowUp") active = Math.max(active - 1, 0);
    else if (e.key === "Enter") run(items[active]);
    else return;
    e.preventDefault();
  }

  onMount(() => {
    input?.focus();
    return () => clearTimeout(timer);
  });

  let list: HTMLElement | undefined = $state();
  $effect(() => {
    void active;
    list?.querySelector("[data-active=true]")?.scrollIntoView({ block: "nearest" });
  });
</script>

<div data-testid="chat-jump" role="presentation" onclick={(e) => e.target === e.currentTarget && (chat.overlay = null)} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[12vh]">
  <div role="dialog" aria-label="Jump to" class="h-fit w-[520px] overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <input
      data-testid="chat-jump-input"
      bind:this={input}
      bind:value={query}
      {oninput}
      {onkeydown}
      placeholder="Jump to a chat, a person or a command"
      aria-label="Jump to"
      spellcheck="false"
      autocomplete="off"
      class="w-full border-b border-ink-800 bg-transparent px-4 py-3 text-sm text-ink-100 outline-none select-text"
    />
    {#if error}<p data-testid="chat-jump-error" class="border-b border-ink-800 px-4 py-2 text-sm text-red-300 select-text">{error}</p>{/if}
    <ul bind:this={list} class="max-h-[50vh] overflow-y-auto py-1">
      {#each items as item, i (item.key)}
        <li>
          <button
            data-testid="chat-jump-item"
            data-kind={item.kind}
            data-active={i === active}
            onclick={() => run(item)}
            onmousemove={() => (active = i)}
            class={["flex w-full items-center gap-3 px-4 py-2 text-left text-sm", i === active ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
          >
            {#if item.kind === "chat"}
              <Avatar chat={item.c} size={26} /><span class="min-w-0 flex-1 truncate">{item.c.title}</span>
              {#if item.c.done}<span class="text-xs text-ink-500">Done</span>{/if}
            {:else if item.kind === "person"}
              <Avatar id={item.p.id} name={item.p.name} size={26} /><span class="min-w-0 flex-1 truncate">{item.p.name} <span class="ml-1 text-xs text-ink-500">{item.p.email ?? ""}</span></span>
              <span class="text-xs text-ink-500">New chat</span>
            {:else}
              <span class="min-w-0 flex-1 truncate">{item.b.label}</span>
              <span class="flex gap-1">
                {#each displayKeys(item.b.keys) as step, si}
                  {#if si > 0}<span class="text-xs text-ink-500">then</span>{/if}
                  {#each step as k}<kbd>{k}</kbd>{/each}
                {/each}
              </span>
            {/if}
          </button>
        </li>
      {:else}
        <li class="px-4 py-3 text-sm text-ink-500">Nothing matches.</li>
      {/each}
    </ul>
  </div>
</div>
