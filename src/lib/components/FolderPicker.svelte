<script lang="ts">
  // Folders by name: opens one (g l), or moves the conversations picked to one (l).
  import { onMount } from "svelte";
  import { Folder, FolderInput } from "@lucide/svelte";
  import { mail } from "#lib/mail.svelte.js";
  import { folderLabel, matchFolders } from "#lib/folders.js";
  import type { MailFolder } from "#lib/api.js";

  let { mode }: { mode: "open" | "move" } = $props();

  let query = $state("");
  let active = $state(0);
  let input: HTMLInputElement | undefined = $state();
  let list: HTMLUListElement | undefined = $state();

  const targets = $derived(mail.moveTargets);
  const choices = $derived(mode === "move" ? mail.moveChoices : mail.openChoices);
  const results = $derived(matchFolders(choices, query));
  /** With folders in several accounts, say whose each one is. */
  const severalAccounts = $derived(mode === "open" && new Set(choices.map((f) => f.accountId)).size > 1);

  function choose(f: MailFolder | undefined) {
    if (!f) return;
    if (mode === "move") mail.moveTo(f);
    else mail.openFolder(f);
  }

  let loading: Promise<void> | undefined;
  let closed = false;

  /** Enter can come before the list has caught up with a folder that's just synced: it waits for that. */
  async function enter() {
    const typed = query;
    if (!results.length) await loading;
    if (!closed && query === typed) choose(results[active]);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "ArrowDown") active = Math.max(0, Math.min(active + 1, results.length - 1));
    else if (e.key === "ArrowUp") active = Math.max(active - 1, 0);
    else if (e.key === "Enter") enter();
    else return;
    e.preventDefault();
    list?.children[active]?.scrollIntoView({ block: "nearest" });
  }

  onMount(() => {
    input?.focus();
    loading = mail.refreshFolders();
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
      {#if mode === "move"}<FolderInput size={18} class="shrink-0 text-accent" />{:else}<Folder size={18} class="shrink-0 text-accent" />{/if}
      <input
        data-testid="folder-input"
        bind:this={input}
        bind:value={query}
        oninput={() => (active = 0)}
        {onkeydown}
        placeholder={mode === "move" ? "Move to…" : "Open folder…"}
        aria-label={mode === "move" ? "Move to folder" : "Open folder"}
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
      {#each results as f, i (f.id)}
        <li>
          <button
            data-testid="folder-item"
            data-folder-id={f.id}
            data-active={i === active}
            onclick={() => choose(f)}
            onmousemove={() => (active = i)}
            class={["flex w-full items-baseline gap-2 px-4 py-2 text-left text-sm", i === active ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
          >
            <span data-testid="folder-name" class="truncate">{folderLabel(f)}</span>
            {#if f.parentPath}<span class="min-w-0 truncate text-xs text-ink-500">in {f.parentPath}</span>{/if}
            <span class="ml-auto flex shrink-0 items-baseline gap-2 pl-2 text-xs text-ink-500">
              {#if severalAccounts}<span class="max-w-40 truncate">{mail.accountOf(f.accountId)?.email}</span>{/if}
              {#if f.unread && mode === "open"}<span data-testid="folder-unread" class="tabular-nums text-ink-100">{f.unread}</span>{/if}
            </span>
          </button>
        </li>
      {:else}
        <li data-testid="folder-none" class="px-4 py-3 text-sm text-ink-500">
          {#if query.trim()}No matching folder
          {:else}No folders yet. Folders you make in Outlook show here once they've synced. Gmail labels don't yet.{/if}
        </li>
      {/each}
    </ul>
    <div class="key-hints border-t border-ink-800 px-4 py-2 text-xs text-ink-500">
      <kbd>↑</kbd> <kbd>↓</kbd> choose · <kbd>Enter</kbd> {mode === "move" ? "move" : "open"} · <kbd>Esc</kbd> cancel
    </div>
  </div>
</div>
