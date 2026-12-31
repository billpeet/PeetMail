<script lang="ts">
  import { onMount } from "svelte";
  import { api, settingsSyncApi } from "#lib/api.js";
  import { chat } from "#lib/chat.svelte.js";
  import type { AccountId } from "#lib/chat.js";

  let busy = $state(false);
  let error = $state<string | null>(null);
  /** What Microsoft says when the organisation doesn't let people approve apps themselves. */
  const needsAdmin = $derived(!!error && /AADSTS(90094|900941|65001|90093)|access_denied|admin/i.test(error));

  /** Accounts that could be connected, and the one that will be. */
  const waiting = $derived((chat.accounts ?? []).filter((a) => !a.connected));
  const account = $derived(waiting.find((a) => a.id === chat.connecting) ?? waiting[0] ?? null);

  /** The sync server that will pass on new messages, if there is one. */
  let server = $state<string | null>(null);
  onMount(() => void settingsSyncApi.status().then((s) => (server = s.server), () => {}));

  async function connect() {
    if (!account) return;
    busy = true;
    error = null;
    try {
      await chat.connect(account.id);
    } catch (e) {
      const msg = String(e);
      if (!msg.endsWith("cancelled")) error = msg;
    } finally {
      busy = false;
    }
  }
</script>

<div data-testid="chat-connect" class="grid h-full place-items-center p-8">
  <div class="max-w-md space-y-4 text-sm text-ink-300">
    <h1 class="text-lg font-semibold text-ink-100">Connect your chats</h1>
    {#if account}
      <h2 class="font-semibold text-ink-100">Teams</h2>
      <p>PeetMail needs your permission to read and send your Teams chats, and to look up people in your organisation. You sign in on Microsoft's page, and your mail stays as it is.</p>
      <p class="text-ink-500">This works with work and school accounts. It's an early version: channels, calls and files stay in Teams.</p>
      {#if server}<p data-testid="chat-connect-server" class="text-ink-500">New messages show as they arrive, with the help of your sync server ({server.replace(/^https?:\/\//, "")}). It hears which chats have something new, never what it says.</p>{/if}
      {#if waiting.length > 1}
        <select data-testid="chat-connect-account" aria-label="Account" value={account.id} onchange={(e) => ((error = null), (chat.connecting = e.currentTarget.value as AccountId))} disabled={busy} class="w-full rounded-md border border-ink-700 bg-ink-900 px-2 py-1.5">
          {#each waiting as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
        </select>
      {/if}
      {#if error}
        <p data-testid="chat-connect-error" class="text-danger select-text">{error}</p>
        {#if needsAdmin}<p>Your organisation may need an administrator to approve this for you.</p>{/if}
      {/if}
      {#if busy}
        <p>Finish in your browser… <button data-testid="chat-connect-cancel" onclick={() => api.cancelSignIn()} class="ml-2 text-ink-500 hover:text-ink-100">Cancel</button></p>
      {:else}
        <button data-testid="chat-connect-button" onclick={connect} class="rounded-md bg-accent px-4 py-2 font-medium text-ink-950">Connect {account.name}</button>
      {/if}
    {:else}
      <h2 class="font-semibold text-ink-100">Teams</h2>
      <p>Sign in to a Microsoft work or school account in PeetMail first (Settings → Accounts), then open this window again.</p>
    {/if}
    {#if !chat.accounts?.some((a) => a.provider === "whatsapp")}
      <div class="space-y-4 border-t border-ink-800 pt-4">
        <h2 class="font-semibold text-ink-100">WhatsApp</h2>
        <p>Link your phone, and your WhatsApp chats show here too.</p>
        <button data-testid="chat-connect-whatsapp" onclick={() => (chat.overlay = "link")} disabled={busy} class="rounded-md border border-ink-700 px-4 py-2 font-medium text-ink-100 hover:bg-ink-900 disabled:opacity-40">Link WhatsApp</button>
      </div>
    {/if}
  </div>
</div>
