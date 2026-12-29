<script lang="ts">
  // One account's out-of-office replies (Settings > Out of office). They're set on the mail
  // server, so it asks for a permission first, and nothing changes until Save.
  import { api, type Account, type Audience, type OutOfOffice } from "#lib/api.js";
  import { changedInput, describe, outOfOffice, toLocalInput } from "#lib/outOfOffice.svelte.js";
  import RichText from "./RichText.svelte";

  let { account }: { account: Account } = $props();

  const google = $derived(account.provider === "google");
  const known = $derived(outOfOffice.accounts[account.id]);

  let form = $state<ReturnType<typeof fill> | null>(null);
  let busy = $state<"connecting" | "saving" | null>(null);
  let error = $state<string | null>(null);
  let saved = $state(false);

  /** A message is null until you edit it, so one written in Outlook goes back untouched. */
  function fill(s: OutOfOffice) {
    return {
      on: s.on,
      start: toLocalInput(s.start),
      end: toLocalInput(s.end),
      message: null as string | null,
      same: s.externalMessage === null,
      externalMessage: null as string | null,
      external: s.external,
      seen: { message: s.message, externalMessage: s.externalMessage, external: s.external },
    };
  }

  /** Changed in Outlook or Gmail meanwhile: the form shows that, with what you changed on top. */
  function refill(f: NonNullable<typeof form>, s: OutOfOffice) {
    const { seen } = f;
    if (s.message === seen.message && s.externalMessage === seen.externalMessage && s.external === seen.external) return;
    form = {
      ...fill(s),
      ...{ on: f.on, start: f.start, end: f.end, message: f.message, externalMessage: f.externalMessage },
      ...(f.external !== seen.external && { external: f.external }),
      ...(f.same !== (seen.externalMessage === null) && { same: f.same }),
    };
  }

  const audiences = $derived<[Audience, string][]>(
    google
      ? [
          ["all", "Everyone"],
          ["contacts", "Only my contacts"],
          // Google Workspace only.
          ...(/@(gmail|googlemail)\.com$/i.test(account.email) ? [] : ([["none", "Only my organisation"]] as [Audience, string][])),
        ]
      : [
          ["all", "Everyone"],
          ["contacts", "My organisation and my contacts"],
          ["none", "Only my organisation"],
        ],
  );

  async function attempt(what: "connecting" | "saving", run: () => Promise<void>) {
    busy = what;
    error = null;
    try {
      await run();
    } catch (err) {
      const msg = String(err);
      if (!msg.endsWith("cancelled")) error = msg;
    } finally {
      busy = null;
    }
  }

  const connect = () =>
    attempt("connecting", async () => {
      await api.connectOutOfOffice(account.id);
      await outOfOffice.check([account.id]);
      const now = outOfOffice.accounts[account.id];
      if (now?.settings) form = fill(now.settings);
      else throw now?.error ?? "The permission wasn't given, so PeetMail can't change these.";
    });

  function save(e: SubmitEvent) {
    e.preventDefault();
    const f = form;
    if (!f) return;
    void attempt("saving", async () => {
      const change = {
        on: f.on,
        start: changedInput(f.start, known?.settings?.start ?? null),
        end: changedInput(f.end, known?.settings?.end ?? null),
        message: f.message,
        same: google || f.same,
        externalMessage: f.externalMessage,
        external: f.external,
        seen: { ...f.seen },
      };
      try {
        await outOfOffice.save(account.id, change);
      } catch (err) {
        await outOfOffice.check([account.id]);
        const now = outOfOffice.accounts[account.id]?.settings;
        if (now) refill(f, now);
        throw err;
      }
      form = null;
      saved = true;
    });
  }

  /** Another message for people outside starts as a copy of the first. From then on it's its own:
   * what you change in the first doesn't get to them. */
  function separate(on: boolean) {
    if (!form) return;
    form.same = !on;
    if (on && known?.settings?.externalMessage === null) form.externalMessage ??= form.message ?? known.settings.message;
  }

  function edit() {
    if (known?.settings) form = fill(known.settings);
    saved = false;
    error = null;
  }

  const input = "rounded-md border border-ink-700 bg-ink-950 px-2 py-1 text-sm text-ink-100 disabled:opacity-40";
  const button = "rounded-md border border-ink-700 px-2.5 py-1 text-xs text-ink-300 hover:text-ink-100 disabled:opacity-40";
</script>

<div data-testid="out-of-office" data-email={account.email} data-active={outOfOffice.isActive(account.id)} class="space-y-3">
  <div class="flex items-center justify-between gap-6">
    <div class="min-w-0">
      <div class="truncate text-sm text-ink-100">{account.email}</div>
      <div data-testid="ooo-status" class="mt-0.5 text-xs text-ink-500">
        {#if !known}Checking…
        {:else if !known.access}PeetMail needs your permission to see and change this.
        {:else if known.settings}{describe(known.settings, outOfOffice.now)}{saved ? " · Saved" : ""}
        {:else}Couldn't check.{/if}
      </div>
    </div>
    {#if busy === "connecting"}
      <span class="flex shrink-0 items-center gap-2 text-xs text-ink-300">Finish in your browser… <button type="button" onclick={() => api.cancelSignIn()} class="text-ink-500 hover:text-ink-100">Cancel</button></span>
    {:else if known && !known.access}
      <button data-testid="ooo-connect" type="button" onclick={connect} class={button}>Allow…</button>
    {:else if known?.settings && !form}
      <button data-testid="ooo-edit" type="button" onclick={edit} class={button}>{known.settings.on ? "Change" : "Set up"}</button>
    {:else if known?.error && !form}
      <button data-testid="ooo-retry" type="button" onclick={() => outOfOffice.check([account.id])} class={button}>Try again</button>
    {/if}
  </div>
  {#if !form && (error ?? known?.error)}<p data-testid="ooo-error" class="text-xs text-red-300">{error ?? known?.error}</p>{/if}

  {#if form && known?.settings}
    <form data-testid="ooo-form" onsubmit={save} oninput={() => (error = null)} class="space-y-3">
      <label class="flex items-center gap-2 text-sm text-ink-300">
        <input type="checkbox" data-testid="ooo-on" bind:checked={form.on} class="size-4 accent-accent" />
        Send out-of-office replies
      </label>
      {#if form.on}
        <div class="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm text-ink-300">
          <label class="flex items-center gap-2">From <input type="datetime-local" data-testid="ooo-start" bind:value={form.start} class={input} /></label>
          <label class="flex items-center gap-2">until <input type="datetime-local" data-testid="ooo-end" bind:value={form.end} class={input} /></label>
          <span class="text-xs text-ink-500">Leave them empty to start now and turn it off yourself.</span>
        </div>
        <div data-testid="ooo-message">
          <!-- With what you wrote so far: it goes and comes back with the checkbox. -->
          {#key form}<RichText html={form.message ?? known.settings.message} placeholder="I'm away until… For anything urgent, contact…" onchange={(h) => form && (form.message = h)} />{/key}
        </div>
        <label class="flex items-center gap-2 text-sm text-ink-300">
          Reply to
          <select data-testid="ooo-audience" bind:value={form.external} class={input}>
            {#each audiences as [value, label] (value)}<option {value}>{label}</option>{/each}
          </select>
        </label>
        {#if !google && form.external !== "none"}
          <label class="flex items-center gap-2 text-sm text-ink-300">
            <input type="checkbox" data-testid="ooo-separate" checked={!form.same} onchange={(e) => separate(e.currentTarget.checked)} class="size-4 accent-accent" />
            A different message for people outside my organisation
          </label>
          {#if !form.same}
            <div data-testid="ooo-external">
              {#key form}<RichText html={form.externalMessage ?? known.settings.externalMessage ?? ""} onchange={(h) => form && (form.externalMessage = h)} />{/key}
            </div>
          {/if}
        {/if}
      {/if}
      <div class="flex items-center justify-end gap-3">
        {#if error}<p data-testid="ooo-error" role="alert" class="mr-auto min-w-0 text-xs text-red-300">{error}</p>{/if}
        <button type="button" onclick={() => ((form = null), (error = null))} class="text-xs text-ink-500 hover:text-ink-100">Cancel</button>
        <button data-testid="ooo-save" disabled={busy !== null} class={button}>{busy === "saving" ? "Saving…" : "Save"}</button>
      </div>
    </form>
  {/if}
</div>
