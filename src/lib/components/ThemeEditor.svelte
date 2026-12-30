<script lang="ts">
  // Makes or changes one of the user's own themes. The whole app shows the colours as they're
  // picked (themes.preview); closing without saving puts the chosen theme back.
  import { onDestroy, onMount, untrack } from "svelte";
  import { themes } from "#lib/themes.svelte.js";
  import { ROLES, exportTheme, palette, problems, type Role, type Theme, type ThemeColors } from "#lib/themes.js";
  import ColorField from "./ColorField.svelte";
  import { claimBack } from "./SidebarDialog.svelte";

  let { theme, onclose }: { theme: Theme; onclose: () => void } = $props();

  const copy = (look: ThemeColors): ThemeColors => ({ ...look, colors: { ...look.colors } });
  let draft = $state(untrack((): Theme => ({ ...theme, dark: copy(theme.dark), light: copy(theme.light) })));
  let which = $state<"dark" | "light">(untrack(() => (themes.dark ? "dark" : "light")));
  let more = $state(untrack(() => ROLES.some((r) => theme.dark.colors?.[r.id] || theme.light.colors?.[r.id])));
  let error = $state<string | null>(null);
  let copied = $state(false);
  let deleting = $state(false);
  let busy = $state(false);
  /** The theme as text, shown to copy by hand when the clipboard refuses. */
  let exported = $state<string | null>(null);

  const look = $derived(draft[which]);
  const shown = $derived(palette(look));
  const warnings = $derived((["dark", "light"] as const).flatMap((w) => problems(draft[w]).map((text) => ({ w, text }))));

  // The preview can be unreadable; the editor that has to undo it can't be. While the colours
  // have a problem it wears the ones PeetMail would have worked out.
  const safe = $derived.by(() => {
    if (!problems(look).length) return undefined;
    const p = palette({ canvas: look.canvas, accent: look.accent });
    return Object.entries(p).map(([token, hex]) => `--color-${token}:${hex}`).join(";");
  });

  $effect(() => {
    themes.preview = $state.snapshot(look) as ThemeColors;
  });
  onDestroy(() => (themes.preview = null));
  // Esc and back leave the editor, not Settings.
  onMount(() => claimBack(onclose));

  function set(role: Role, hex: string | null) {
    const colors = { ...look.colors };
    if (hex) colors[role] = hex;
    else delete colors[role];
    draft[which] = { ...look, colors };
  }

  async function attempt(run: () => Promise<unknown>) {
    if (busy) return;
    busy = true;
    error = null;
    try {
      await run();
      onclose();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  function save(e: SubmitEvent) {
    e.preventDefault();
    attempt(() => themes.save($state.snapshot(draft) as Theme));
  }

  async function share() {
    const text = exportTheme($state.snapshot(draft) as Theme);
    try {
      await navigator.clipboard.writeText(text);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      exported = text;
    }
  }

  const button = "rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100";
</script>

<form data-testid="theme-editor" data-safe={!!safe} style={safe} onsubmit={save} class={["space-y-5", safe && "-m-4 rounded-lg bg-ink-900 p-4 text-ink-100"]}>
  <label class="block space-y-1.5">
    <span class="text-sm text-ink-100">Name</span>
    <!-- svelte-ignore a11y_autofocus -->
    <input data-testid="theme-name" bind:value={draft.name} maxlength="40" autofocus spellcheck="false" class="block w-full rounded-md border border-ink-700 bg-ink-950 px-2 py-1.5 text-sm text-ink-100 outline-none select-text focus:border-accent" />
  </label>

  <div role="tablist" aria-label="Look" class="flex w-fit gap-1 rounded-lg border border-ink-800 bg-ink-950/50 p-1">
    {#each ["dark", "light"] as const as w (w)}
      <button type="button" role="tab" data-testid="theme-look-{w}" aria-selected={which === w} onclick={() => (which = w)} class={["rounded-md px-3 py-1 text-sm", which === w ? "bg-ink-800 text-ink-100" : "text-ink-500 hover:text-ink-100"]}>{w === "dark" ? "Dark" : "Light"}</button>
    {/each}
  </div>

  <!-- Above the colours, so it's in sight whichever one caused it. -->
  {#if warnings.length}
    <ul data-testid="theme-warnings" class="space-y-1 rounded-md border border-warning/40 bg-warning-surface px-3 py-2 text-sm text-ink-100">
      {#each warnings as w (w.w + w.text)}<li>{w.w === "dark" ? "Dark" : "Light"}: {w.text}</li>{/each}
    </ul>
  {/if}

  <div class="divide-y divide-ink-800 rounded-lg border border-ink-800 bg-ink-950/40 px-4">
    <ColorField id="canvas" label="Background" value={look.canvas} onchange={(hex) => (draft[which] = { ...look, canvas: hex })} />
    <ColorField id="accent" label="Accent" value={look.accent} onchange={(hex) => (draft[which] = { ...look, accent: hex })} />
  </div>

  <div class="space-y-2">
    <button type="button" data-testid="theme-more" aria-expanded={more} onclick={() => (more = !more)} class="text-sm text-accent hover:underline">{more ? "Hide" : "Set"} other colours</button>
    {#if more}
      <div class="divide-y divide-ink-800 rounded-lg border border-ink-800 bg-ink-950/40 px-4">
        {#each ROLES as r (r.id)}
          <ColorField id={r.id} label={r.label} value={look.colors?.[r.id] ?? shown[r.token]} onchange={(hex) => set(r.id, hex)} onreset={look.colors?.[r.id] ? () => set(r.id, null) : undefined} />
        {/each}
      </div>
    {/if}
  </div>

  {#if error}<p data-testid="theme-editor-error" role="alert" class="text-sm text-danger select-text">{error}</p>{/if}

  {#if exported}
    <label class="block space-y-1.5">
      <span class="text-sm text-ink-100">PeetMail couldn't reach the clipboard. Copy the theme from here:</span>
      <textarea data-testid="theme-exported" readonly rows="6" value={exported} onfocus={(e) => e.currentTarget.select()} class="w-full resize-y rounded-md border border-ink-700 bg-ink-950 px-2 py-1.5 font-mono text-xs text-ink-100 outline-none select-text focus:border-accent"></textarea>
    </label>
  {/if}

  <div class="flex flex-wrap items-center gap-2">
    <button data-testid="theme-save" disabled={busy} class="disabled:opacity-50 rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-chrome">Save</button>
    <button type="button" data-testid="theme-cancel" onclick={onclose} class={button}>Cancel</button>
    <button type="button" data-testid="theme-copy" title="Copy the theme as text, to share or to use on another PC" onclick={share} class={button}>{copied ? "Copied" : "Copy"}</button>
    {#if theme.id}
      <span class="ml-auto">
        {#if deleting}
          <button type="button" data-testid="theme-delete-confirm" disabled={busy} onclick={() => attempt(() => themes.remove(theme.id))} class="rounded-md border border-danger/60 px-3 py-1.5 text-sm text-danger hover:bg-danger-surface">Delete for good</button>
        {:else}
          <button type="button" data-testid="theme-delete" onclick={() => (deleting = true)} class="rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:border-danger/60 hover:text-danger">Delete…</button>
        {/if}
      </span>
    {/if}
  </div>
</form>
