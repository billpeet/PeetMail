<script lang="ts">
  // Folders and Gmail labels by name: opens one (g l), or moves the conversations picked to a
  // folder (l). In Gmail l puts a label on them or takes it off; Ctrl+Enter archives them too.
  import { onMount, tick } from "svelte";
  import { Check, Folder, FolderInput, Minus, Plus, Tag } from "@lucide/svelte";
  import { mail } from "#lib/mail.svelte.js";
  import { folderKey, folderLabel, matchFolders, newLabelName } from "#lib/folders.js";
  import type { MailFolder } from "#lib/api.js";

  let { mode }: { mode: "open" | "move" } = $props();

  let query = $state("");
  let input: HTMLInputElement | undefined = $state();
  let list: HTMLUListElement | undefined = $state();

  const targets = $derived(mail.moveTargets);
  const choices = $derived(mode === "move" ? mail.moveChoices : mail.openChoices);
  const labelling = $derived(mode === "move" && mail.labelling);
  /** How many of the conversations picked have each label. Nothing shows until it's known: what
   * Enter does to one, and its place in the list, depend on it. */
  let has = $state.raw<Map<number, number> | null>(null);
  const waiting = $derived(labelling && !has);
  const on = (f: MailFolder) => (f.label && has?.get(f.id)) || 0;
  const results = $derived.by(() => {
    if (waiting) return [];
    const found = matchFolders(choices, query);
    // What they have comes first, to take off.
    return labelling && !query.trim() ? [...found.filter((f) => on(f)), ...found.filter((f) => !on(f))] : found;
  });
  /** A label that isn't there yet, to make: the last row. */
  const fresh = $derived(labelling && !waiting ? newLabelName(choices.filter((f) => f.label), query) : null);
  const keys = $derived([...results.map(folderKey), ...(fresh ? ["new"] : [])]);
  /** The row the arrows or the mouse went to, by what it is: the list can change under it. */
  let at = $state<string | null>(null);
  const active = $derived(Math.max(0, at === null ? 0 : keys.indexOf(at)));
  /** What's being picked from. */
  const what = $derived(mail.foldersName === "Labels" ? "label" : mail.foldersName === "Folders and labels" ? "folder or label" : "folder");
  /** With folders in several accounts, say whose each one is. */
  const severalAccounts = $derived(mode === "open" && new Set(choices.map((f) => f.accountId)).size > 1);

  function choose(f: MailFolder | undefined, archive = false) {
    if (!f) {
      if (fresh) mail.labelNew(fresh, archive);
    } else if (mode === "open") mail.openFolder(f);
    else if (f.label) mail.labelPicked(f, archive || on(f) < targets.length, archive);
    else mail.moveTo(f);
  }

  let loading: Promise<void> | undefined;
  let counting: Promise<void> | undefined;
  let closed = false;

  /** Enter can come before the list has caught up with a folder that's just synced: it waits for that. */
  async function enter(archive: boolean) {
    const typed = query;
    if (waiting) await counting;
    if (!results.length) await loading;
    if (!closed && query === typed) choose(results[active], archive);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "ArrowDown") at = keys[Math.min(active + 1, keys.length - 1)] ?? null;
    else if (e.key === "ArrowUp") at = keys[Math.max(active - 1, 0)] ?? null;
    else if (e.key === "Enter") enter(e.ctrlKey || e.metaKey);
    else return;
    e.preventDefault();
    tick().then(() => list?.children[active]?.scrollIntoView({ block: "nearest" }));
  }

  onMount(() => {
    input?.focus();
    loading = mail.refreshFolders();
    if (labelling) counting = mail.labelsPicked().then((n) => (has = new Map(n)), () => (has = new Map())).then(() => {});
    return () => (closed = true);
  });
</script>

<div
  data-testid="folder-picker"
  data-mode={mode}
  onclick={(e) => e.target === e.currentTarget && (mail.overlay = null)}
  role="presentation"
  class="dialog-backdrop fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[15vh]"
>
  <div class="dialog-sheet h-fit w-[460px] overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <div class="flex items-center gap-3 border-b border-ink-800 px-4">
      {#if labelling}<Tag size={18} class="shrink-0 text-accent" />{:else if mode === "move"}<FolderInput size={18} class="shrink-0 text-accent" />{:else}<Folder size={18} class="shrink-0 text-accent" />{/if}
      <input
        data-testid="folder-input"
        bind:this={input}
        bind:value={query}
        oninput={() => (at = null)}
        {onkeydown}
        placeholder={labelling ? "Label, or move to…" : mode === "move" ? "Move to…" : `Open ${what}…`}
        aria-label={labelling ? "Label or move" : mode === "move" ? "Move to folder" : `Open ${what}`}
        spellcheck="false"
        autocomplete="off"
        class="w-full bg-transparent py-3 text-sm text-ink-100 outline-none select-text"
      />
    </div>
    {#if mode === "move" && targets.length}
      <p data-testid="folder-target" class="truncate border-b border-ink-800 px-4 py-2 text-xs text-ink-500">
        {targets.length > 1 ? `${targets.length} conversations` : targets[0].subject || "(no subject)"}
      </p>
    {/if}
    <ul bind:this={list} class="max-h-[50vh] overflow-y-auto py-1">
      {#each results as f, i (folderKey(f))}
        <li>
          <button
            data-testid="folder-item"
            data-folder-id={f.id}
            data-active={i === active}
            data-on={labelling && f.label ? (on(f) === targets.length ? "all" : on(f) ? "some" : "none") : undefined}
            aria-pressed={labelling && f.label ? on(f) === targets.length : undefined}
            onclick={() => choose(f)}
            onmousemove={() => (at = folderKey(f))}
            class={["flex w-full items-baseline gap-2 px-4 py-2 text-left text-sm", i === active ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
          >
            {#if labelling}
              <span class="w-3.5 shrink-0 self-center text-accent">{#if on(f) === targets.length && f.label}<Check size={14} strokeWidth={3} />{:else if on(f)}<Minus size={14} strokeWidth={3} />{/if}</span>
            {/if}
            {#if f.label}<span style:background-color={f.color} class={["size-2.5 shrink-0 self-center rounded-full", !f.color && "border border-ink-500"]}></span>{/if}
            <span data-testid="folder-name" class="truncate">{folderLabel(f)}</span>
            {#if f.parentPath}<span class="min-w-0 truncate text-xs text-ink-500">in {f.parentPath}</span>{/if}
            <span class="ml-auto flex shrink-0 items-baseline gap-2 pl-2 text-xs text-ink-500">
              {#if severalAccounts}<span class="max-w-40 truncate">{mail.accountOf(f.accountId)?.email}</span>{/if}
              {#if f.unread && mode === "open"}<span data-testid="folder-unread" class="tabular-nums text-ink-100">{f.unread}</span>{/if}
            </span>
          </button>
        </li>
      {/each}
      {#if fresh}
        <li>
          <button
            data-testid="folder-new"
            data-active={active === results.length}
            onclick={() => choose(undefined)}
            onmousemove={() => (at = "new")}
            class={["flex w-full items-center gap-2 px-4 py-2 text-left text-sm", active === results.length ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
          >
            <Plus size={14} class="shrink-0 text-accent" /> <span class="truncate">New label “{fresh}”</span>
          </button>
        </li>
      {:else if !results.length && !waiting}
        <li data-testid="folder-none" class="px-4 py-3 text-sm text-ink-500">
          {#if query.trim()}No matching {what}
          {:else}No folders yet. Folders you make in Outlook and labels you make in Gmail show here once they've synced.{/if}
        </li>
      {/if}
    </ul>
    <div class="key-hints border-t border-ink-800 px-4 py-2 text-xs text-ink-500">
      {#if labelling}<kbd>Enter</kbd> add or remove · <kbd>Ctrl</kbd> <kbd>Enter</kbd> label and archive · <kbd>Esc</kbd> cancel
      {:else}<kbd>↑</kbd> <kbd>↓</kbd> choose · <kbd>Enter</kbd> {mode === "move" ? "move" : "open"} · <kbd>Esc</kbd> cancel{/if}
    </div>
  </div>
</div>
