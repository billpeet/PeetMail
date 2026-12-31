<script lang="ts">
  // / or Ctrl+K: any chat, anyone the service can find, anything said, or any command, from one
  // box. Chats and messages come from disk as you type; people without a chat are looked up
  // a moment later.
  import { onMount } from "svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { filterChats, hitParts, type Chat, type ChatKey, type Hit } from "#lib/chat.js";
  import { PeopleSearch, type Found } from "#lib/chatPeople.svelte.js";
  import { listDate } from "#lib/format.js";
  import { score } from "#lib/fuzzy.js";
  import { displayKeys, type Binding } from "#lib/keys.svelte.js";
  import { latestOnly, STALE } from "#lib/latest.js";
  import AccountDot from "./AccountDot.svelte";
  import Avatar from "./Avatar.svelte";

  /** `active`: the bindings that could run on the screen this opened over. */
  let { active: runnable, onopen }: { active: Binding[]; onopen: () => void } = $props();

  let query = $state("");
  /** The highlighted item, by what it is: others can come above it while Enter is on its way. */
  let activeKey = $state<string | null>(null);
  const people = new PeopleSearch();
  type HitIn = Hit & { chat: ChatKey };
  let hits = $state.raw<HitIn[]>([]);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let input: HTMLInputElement | undefined = $state();
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Given up on: a chat that's still being made mustn't take over the window. */
  let closed = false;

  // An action with two keys shows once.
  const commands = $derived(runnable.filter((b, i) => b.id !== "chat.jump" && runnable.findIndex((o) => o.label === b.label) === i));

  type Item = { key: string; kind: "chat"; c: Chat } | { key: string; kind: "person"; p: Found } | { key: string; kind: "message"; h: HitIn; c: Chat } | { key: string; kind: "command"; b: Binding };

  const q = $derived(query.trim());
  const several = $derived(chat.connected.length > 1);
  const items = $derived.by<Item[]>(() => {
    const at = (accountId: string, id: string | null | undefined) => `${accountId}/${id}`;
    const direct = new Set(chat.shownChats.filter((c) => c.kind === "oneOnOne").map((c) => at(c.accountId, c.members[0]?.id)));
    // Room for each account's.
    const most = chat.shown.length > 1 ? 3 : 5;
    // In the order they were found (chatPeople.svelte.ts).
    const n: Record<string, number> = {};
    const strangers = people.found.filter((p) => !direct.has(at(p.accountId, p.id)) && (n[p.accountId] = (n[p.accountId] ?? 0) + 1) <= most);
    // A chat with just that person before groups they're in.
    const chats = filterChats(chat.shownChats, q).toSorted((a, b) => (q ? Number(b.kind === "oneOnOne") - Number(a.kind === "oneOnOne") : 0));
    return [
      ...chats.slice(0, 6).map((c) => ({ key: c.key, kind: "chat" as const, c })),
      ...strangers.map((p) => ({ key: `p-${at(p.accountId, p.id)}`, kind: "person" as const, p })),
      ...hits.flatMap((h) => {
        const c = chat.shownChats.find((x) => x.key === h.chat);
        return c ? [{ key: `m-${h.chat}-${h.id}`, kind: "message" as const, h, c }] : [];
      }),
      ...commands
        .map((b) => ({ b, s: score(b.label, q) }))
        .filter((r) => r.s > 50 || !q)
        .sort((a, z) => z.s - a.s)
        .slice(0, q ? 6 : commands.length)
        .map(({ b }) => ({ key: b.id, kind: "command" as const, b })),
    ];
  });

  const active = $derived(Math.max(0, items.findIndex((i) => i.key === activeKey)));
  // The first one is highlighted from when it shows, and stays so.
  $effect(() => {
    if (!items.some((i) => i.key === activeKey)) activeKey = items[0]?.key ?? null;
  });

  const find = latestOnly((words: string) => chat.search(words));
  function oninput() {
    activeKey = null;
    error = null;
    people.clear();
    clearTimeout(timer);
    // The last hits stay until the new ones are here: a moment, and the list doesn't blink.
    find(q).then((r) => r !== STALE && (hits = r), (e) => (error = String(e)));
    // Chats and commands still work without them; New chat says what's wrong with the lookup.
    if (q.length > 1) timer = setTimeout(() => people.look(chat.shown.map((a) => a.id), q), 250);
  }

  async function run(item: Item | undefined) {
    if (!item || busy) return;
    if (item.kind === "command") {
      chat.overlay = null;
      item.b.run(new KeyboardEvent("keydown"));
    } else if (item.kind === "chat") {
      chat.goTo(item.c.key);
      onopen();
    } else if (item.kind === "message") {
      // Not into the message box: q, + and Shift+K act on the message found.
      chat.goTo(item.c.key, item.h.id);
    } else {
      busy = true;
      try {
        if (await chat.create(item.p.accountId, [item.p], null, () => !closed)) onopen();
      } catch (e) {
        error = String(e);
      }
      busy = false;
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === "ArrowDown") activeKey = items[Math.min(active + 1, items.length - 1)]?.key ?? null;
    else if (e.key === "ArrowUp") activeKey = items[Math.max(active - 1, 0)]?.key ?? null;
    else if (e.key === "Enter") run(items[active]);
    else return;
    e.preventDefault();
  }

  onMount(() => {
    input?.focus();
    return () => ((closed = true), clearTimeout(timer), people.clear());
  });

  let list: HTMLElement | undefined = $state();
  $effect(() => {
    void active;
    list?.querySelector("[data-active=true]")?.scrollIntoView({ block: "nearest" });
  });
</script>

<div data-testid="chat-jump" role="presentation" onclick={(e) => e.target === e.currentTarget && (chat.overlay = null)} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[12vh]">
  <div role="dialog" aria-label="Search" class="h-fit w-[520px] overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <input
      data-testid="chat-jump-input"
      bind:this={input}
      bind:value={query}
      {oninput}
      {onkeydown}
      placeholder="Search chats, people and messages, or run a command"
      aria-label="Search"
      spellcheck="false"
      autocomplete="off"
      class="w-full border-b border-ink-800 bg-transparent px-4 py-3 text-sm text-ink-100 outline-none select-text"
    />
    {#if error}<p data-testid="chat-jump-error" class="border-b border-ink-800 px-4 py-2 text-sm text-danger select-text">{error}</p>{/if}
    <ul bind:this={list} class="max-h-[50vh] overflow-y-auto py-1">
      {#each items as item, i (item.key)}
        <li>
          <button
            data-testid="chat-jump-item"
            data-kind={item.kind}
            data-active={i === active}
            onclick={() => run(item)}
            onmousemove={() => (activeKey = item.key)}
            class={["flex w-full items-center gap-3 px-4 py-2 text-left text-sm", i === active ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
          >
            {#if item.kind === "chat"}
              <Avatar chat={item.c} size={26} /><span class="min-w-0 flex-1 truncate">{item.c.title}</span>
              {#if several}<AccountDot id={item.c.accountId} />{/if}
              {#if item.c.done}<span class="text-xs text-ink-500">Done</span>{/if}
            {:else if item.kind === "person"}
              <Avatar id={item.p.id} name={item.p.name} size={26} /><span class="min-w-0 flex-1 truncate">{item.p.name} <span class="ml-1 text-xs text-ink-500">{item.p.email ?? ""}</span></span>
              {#if several}<AccountDot id={item.p.accountId} />{/if}<span class="text-xs text-ink-500">New chat{several ? ` in ${chat.labelOf(item.p.accountId)}` : ""}</span>
            {:else if item.kind === "message"}
              <span class="self-start pt-0.5"><Avatar chat={item.c} size={26} /></span>
              <span class="min-w-0 flex-1">
                <span class="flex items-baseline gap-2 text-xs text-ink-500">
                  <span class="min-w-0 flex-1 truncate">{item.h.mine ? "You" : item.h.fromName}{item.c.kind === "oneOnOne" && !item.h.mine ? "" : ` in ${item.c.title}`}</span>
                  {#if several}<AccountDot id={item.c.accountId} />{/if}
                  <span class="shrink-0">{listDate(item.h.at)}</span>
                </span>
                <span class="line-clamp-2">{#each hitParts(item.h.text) as p}{#if p.hit}<mark class="bg-transparent font-semibold text-tone-3">{p.text}</mark>{:else}{p.text}{/if}{/each}</span>
              </span>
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
