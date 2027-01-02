<script lang="ts">
  // One Google account in Settings > Calendar: which of its calendars show. PeetMail asks Google
  // for the permission to see them the first time.
  import { onMount } from "svelte";
  import { api, type Account, type GoogleCalendar } from "#lib/api.js";
  import { calendars } from "#lib/calendars.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import { refusal } from "#lib/people.svelte.js";

  let { account }: { account: Account } = $props();

  const needs = $derived(calendars.needs[account.id]);
  const list = $derived(calendars.of(account.id));
  let loading = $state(true);
  let connecting = $state(false);
  let error = $state<string | null>(null);

  async function load() {
    try {
      await calendars.loadOne(account.id, true);
      error = null;
    } catch {
      error = "PeetMail couldn't ask Google for the list. What's here is from the last time.";
    }
    loading = false;
  }
  onMount(() => void load());

  async function allow() {
    connecting = true;
    error = null;
    try {
      await api.reconnectAccount(account.id, [needs]);
      await load();
      // The ones that are on in Google Calendar are on here: get what's in them.
      void mail.syncNow();
    } catch (e) {
      error = refusal(e);
    } finally {
      connecting = false;
    }
  }
  const about = (c: GoogleCalendar) => (c.primary ? "Your own. Invitations and reminders still work while it's off." : c.canEdit ? "" : "You can see this one, not change it.");
</script>

<div data-testid="google-calendars" data-email={account.email} class="space-y-2">
  <div class="flex items-center justify-between gap-6">
    <div class="min-w-0">
      <div class="truncate text-sm text-ink-100">{account.email}</div>
      {#if error}
        <p data-testid="google-calendars-error" class="mt-0.5 text-xs text-danger">{error}</p>
      {:else if needs}
        <p class="mt-0.5 text-xs text-ink-500">Shows your own calendar. To show the others, like shared ones and holidays, PeetMail needs permission to see which there are.</p>
      {:else if loading && !list.length}
        <p class="mt-0.5 text-xs text-ink-500">Looking…</p>
      {/if}
    </div>
    {#if connecting}
      <span class="flex shrink-0 items-center gap-3 text-xs text-ink-300">
        Finish in your browser…
        <button data-testid="google-calendars-cancel" onclick={() => api.cancelSignIn()} class="text-ink-500 hover:text-ink-100">Cancel</button>
      </span>
    {:else if needs}
      <button data-testid="google-calendars-allow" onclick={allow} class="shrink-0 rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100">Allow</button>
    {/if}
  </div>
  {#each list as c (c.id)}
    <label class="flex items-center gap-3 text-sm text-ink-100">
      <input type="checkbox" data-testid="google-calendar" data-calendar={c.id} checked={c.shown} onchange={(e) => calendars.setShown(c, e.currentTarget.checked)} class="size-4 shrink-0 accent-accent" />
      <span class={["size-2.5 shrink-0 rounded-full", mail.accountColor(account.id)]} style:background-color={c.primary ? null : c.color}></span>
      <span class="min-w-0 truncate">{c.name}</span>
      <span class="min-w-0 truncate text-xs text-ink-500">{about(c)}</span>
    </label>
  {/each}
</div>
