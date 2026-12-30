<script lang="ts">
  // Settings → Appearance: light or dark, the themes to pick from, and the user's own.
  import { tick, untrack } from "svelte";
  import { Check, Pencil, Plus } from "@lucide/svelte";
  import { themes } from "#lib/themes.svelte.js";
  import { freeName, importTheme, palette, startFrom, type Appearance, type Theme } from "#lib/themes.js";
  import SettingRow from "./SettingRow.svelte";
  import SettingsCard from "./SettingsCard.svelte";
  import ThemeEditor from "./ThemeEditor.svelte";

  let editing = $state.raw<Theme | null>(null);
  let importing = $state(false);
  let pasted = $state("");
  let error = $state<string | null>(null);

  async function attempt(run: () => unknown) {
    error = null;
    try {
      await run();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  const names = $derived(themes.all.map((t) => t.name));

  /** Opens a pasted theme in the editor: seen, with what's hard to read in it, before it's kept. */
  const open = () =>
    attempt(() => {
      const t = importTheme(pasted);
      editing = { id: "", ...t, name: freeName(t.name, names) };
      importing = false;
      pasted = "";
    });

  /** Closes the editor, and puts the keyboard back where it was: the theme, or New theme. */
  async function close() {
    const id = editing?.id || (themes.current.id !== before ? themes.current.id : null);
    editing = null;
    await tick();
    const card = id && section?.querySelector<HTMLElement>(`[data-theme-id="${id}"]`);
    (card || section?.querySelector<HTMLElement>("[data-testid=theme-new]"))?.focus();
  }
  let section: HTMLElement | undefined = $state();
  /** The theme that was on when the editor opened. A new one that was saved is on now. */
  let before = "";
  $effect(() => {
    if (editing) before = untrack(() => themes.current.id);
  });

  const button = "flex items-center gap-1.5 rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100 disabled:opacity-50";
</script>

{#snippet card(t: Theme, own: boolean)}
  {@const p = palette(themes.dark ? t.dark : t.light)}
  {@const on = themes.current.id === t.id}
  <div class="group relative">
    <button
      type="button"
      data-testid="theme-card"
      data-theme-id={t.id}
      aria-pressed={on}
      onclick={() => attempt(() => themes.pick(t.id))}
      class={["block w-full overflow-hidden rounded-lg border text-left outline-none focus-visible:ring-2 focus-visible:ring-accent", on ? "border-accent" : "border-ink-700 hover:border-ink-500"]}
    >
      <!-- The app in miniature, in the theme's own colours. -->
      <span aria-hidden="true" class="block h-20" style:background={p["ink-950"]}>
        <span class="flex h-3.5 items-center gap-1 px-2" style:background={p.chrome}>
          <span class="size-1.5 rounded-full" style:background={p.accent}></span>
          <span class="h-1 w-8 rounded-full" style:background={p["ink-500"]}></span>
        </span>
        <span class="block space-y-1 p-1.5">
          {#each [["ink-800", "ink-100", "accent"], ["ink-950", "ink-300", "tone-3"], ["ink-950", "ink-300", "tone-5"]] as [row, text, dot]}
            <span class="flex h-3.5 items-center gap-1.5 rounded-sm px-1.5" style:background={p[row]}>
              <span class="size-1.5 shrink-0 rounded-full" style:background={p[dot]}></span>
              <span class="h-1 w-1/4 rounded-full" style:background={p[text]}></span>
              <span class="h-1 w-1/2 rounded-full" style:background={p["ink-500"]}></span>
            </span>
          {/each}
        </span>
      </span>
      <span class={["flex h-9 items-center gap-1.5 border-t border-ink-800 bg-ink-900 px-2.5 text-sm", own && "pr-9", on ? "text-ink-100" : "text-ink-300"]}>
        <span class="truncate">{t.name}</span>
        {#if on}<Check size={14} class="shrink-0 text-accent" />{/if}
      </span>
    </button>
    {#if own}
      <button type="button" data-testid="theme-edit" title="Edit {t.name}" aria-label="Edit {t.name}" onclick={() => (editing = t)} class="icon-btn absolute right-1 bottom-1 size-7"><Pencil size={13} /></button>
    {/if}
  </div>
{/snippet}

{#if editing}
  <ThemeEditor theme={editing} onclose={close} />
{:else}
  <SettingsCard>
    <SettingRow label="Light or dark" hint="Every theme has both.">
      <select
        data-testid="appearance-select"
        aria-label="Light or dark"
        value={themes.appearance}
        onchange={(e) => attempt(() => themes.setAppearance(e.currentTarget.value as Appearance))}
        class="rounded-md border border-ink-700 bg-ink-950 px-2 py-1 text-sm text-ink-100 outline-none focus:border-accent"
      >
        <option value="dark">Dark</option>
        <option value="light">Light</option>
        <option value="system">Match the system</option>
      </select>
    </SettingRow>
  </SettingsCard>

  <section class="space-y-3">
    <h3 class="text-sm font-medium text-ink-100">Theme</h3>
    <div class="grid grid-cols-[repeat(auto-fill,minmax(9.5rem,1fr))] gap-3">
      {#each themes.all.slice(0, themes.all.length - themes.custom.length) as t (t.id)}{@render card(t, false)}{/each}
    </div>
  </section>

  <section bind:this={section} data-testid="own-themes" class="space-y-3">
    <h3 class="text-sm font-medium text-ink-100">Your themes</h3>
    {#if themes.custom.length}
      <div class="grid grid-cols-[repeat(auto-fill,minmax(9.5rem,1fr))] gap-3">
        {#each themes.custom as t (t.id)}{@render card(t, true)}{/each}
      </div>
    {:else}
      <p class="text-xs leading-relaxed text-ink-500">Pick a background and an accent, and PeetMail works out the rest. A new theme starts from the one you're using.</p>
    {/if}
    <div class="flex gap-2">
      <button type="button" data-testid="theme-new" onclick={() => (editing = startFrom(themes.current, names))} class={button}><Plus size={14} />New theme</button>
      <button type="button" data-testid="theme-import" aria-expanded={importing} onclick={() => ((importing = !importing), (error = null))} class={button}>Import…</button>
    </div>
    {#if importing}
      <div class="space-y-2">
        <textarea
          data-testid="theme-import-text"
          bind:value={pasted}
          rows="6"
          spellcheck="false"
          aria-label="Theme to import"
          placeholder={'Paste a theme here (Copy, in the theme editor, makes one).'}
          class="w-full resize-y rounded-md border border-ink-700 bg-ink-950 px-2 py-1.5 font-mono text-xs text-ink-100 outline-none select-text focus:border-accent"
        ></textarea>
        <button type="button" data-testid="theme-import-add" disabled={!pasted.trim()} onclick={open} class={button}>Open</button>
      </div>
    {/if}
    {#if error}<p data-testid="theme-error" role="alert" class="text-sm text-danger select-text">{error}</p>{/if}
  </section>
{/if}
