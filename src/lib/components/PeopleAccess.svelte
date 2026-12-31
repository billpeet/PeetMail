<script lang="ts">
  // One account in Settings > Mail > Address suggestions: whether PeetMail may look in its
  // contacts and its organisation's directory for people to write to.
  import { api, type Account, type PeopleAccess } from "#lib/api.js";
  import { refusal } from "#lib/people.svelte.js";

  let { account }: { account: Account } = $props();

  let access = $state<PeopleAccess | null>(null);
  let connecting = $state(false);
  let error = $state<string | null>(null);
  $effect(() => {
    api.peopleAccess(account.id).then((a) => (access = a), (e) => (error = String(e)));
  });

  const status = $derived(
    !access ? "" : access.contacts ? (access.directory ? "Suggests your contacts and your organisation" : "Suggests your contacts") : access.directory ? "Suggests your organisation, not your contacts" : "Suggests people from your mail only",
  );

  async function connect() {
    connecting = true;
    error = null;
    try {
      access = await api.connectPeople(account.id);
    } catch (e) {
      error = refusal(e);
    } finally {
      connecting = false;
    }
  }
</script>

<div data-testid="people-access" data-email={account.email} class="flex items-center justify-between gap-6">
  <div class="min-w-0">
    <div class="truncate text-sm text-ink-100">{account.email}</div>
    {#if error}
      <p data-testid="people-access-error" class="mt-0.5 text-xs text-danger">{error}</p>
    {:else}
      <p data-testid="people-access-status" class="mt-0.5 text-xs text-ink-500">{status}</p>
    {/if}
  </div>
  {#if connecting}
    <span class="flex shrink-0 items-center gap-3 text-xs text-ink-300">
      Finish in your browser…
      <button data-testid="people-access-cancel" onclick={() => api.cancelSignIn()} class="text-ink-500 hover:text-ink-100">Cancel</button>
    </span>
  {:else if access && !access.contacts}
    <button data-testid="people-access-allow" onclick={connect} class="shrink-0 rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100">Allow</button>
  {/if}
</div>
