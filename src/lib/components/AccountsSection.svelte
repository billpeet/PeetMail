<script lang="ts">
  // Settings > Accounts: every mailbox in the unified inbox, add another, sign one out. With
  // settings sync on, also the accounts your other PCs use (sign in to them here), and signing
  // out asks whether it's for this PC or everywhere. Shared mailboxes are listed under the
  // account they're opened with.
  import { api, settingsSyncApi, type ElsewhereAccount, type Provider } from "#lib/api.js";
  import { mail } from "#lib/mail.svelte.js";
  import { settingsSync } from "#lib/settingsSync.svelte.js";
  import { refusal } from "#lib/people.svelte.js";
  import SharedMailboxForm from "./SharedMailboxForm.svelte";

  /** Each account, then the shared mailboxes it opens. */
  const rows = $derived.by(() => {
    const all = mail.boot?.accounts ?? [];
    return all.filter((a) => !a.sharedVia).flatMap((a) => [a, ...all.filter((s) => s.sharedVia === a.id)]);
  });
  /** Accounts that can open one: work or school ones, as far as their address tells. */
  const owners = $derived(mail.ownAccounts.filter((a) => a.provider === "microsoft" && !/@(outlook|hotmail|live|msn)\./i.test(a.email)));
  let addingShared = $state(false);

  let busy = $state(false);
  let error = $state<string | null>(null);

  async function add(provider: Provider) {
    busy = true;
    error = null;
    try {
      await api.signIn(provider);
      await mail.init();
    } catch (err) {
      const msg = String(err);
      if (!msg.endsWith("cancelled")) error = msg;
    } finally {
      busy = false;
    }
  }

  let reconnecting = $state<number | null>(null);
  /** Sign in again in place: fixes an expired sign-in without removing the account or its mail. */
  async function reconnect(id: number) {
    reconnecting = id;
    error = null;
    try {
      await api.reconnectAccount(id);
      await mail.init();
    } catch (err) {
      const msg = String(err);
      if (!msg.endsWith("cancelled")) error = msg;
    } finally {
      reconnecting = null;
    }
  }

  /** The account whose sign-out is asking "this PC or everywhere" (settings sync on). */
  let choosing = $state<number | null>(null);

  async function signOut(id: number, everywhere = false) {
    choosing = null;
    try {
      await api.signOut(id, everywhere);
      await mail.init();
      if (!mail.account) mail.overlay = null;
    } catch (err) {
      error = String(err);
    }
  }

  /** An account from another PC: signs in to it here (the sign-in page suggests its address). */
  async function signInElsewhere(a: ElsewhereAccount) {
    busy = true;
    error = null;
    try {
      if (a.provider === "shared") {
        // Its tab, if it has one, came with the splits.
        const owner = mail.ownAccounts.find((o) => o.email.toLowerCase() === a.via?.toLowerCase());
        if (!owner) throw `Sign in to ${a.via} first.`;
        await api.addSharedMailbox(owner.id, a.email, false);
      } else {
        await api.signIn(a.provider, a.oauthApp, a.email);
      }
      await mail.init();
    } catch (err) {
      error = a.provider === "shared" ? refusal(err) : String(err).endsWith("cancelled") ? null : String(err);
    } finally {
      busy = false;
    }
  }

  async function dismiss(a: ElsewhereAccount) {
    try {
      await settingsSyncApi.dismissElsewhere(a.provider, a.email);
      await mail.refreshElsewhere();
    } catch (err) {
      error = String(err);
    }
  }

  /** Can this PC sign in with the app that account uses? (Your own app isn't synced.) */
  const canUse = (a: ElsewhereAccount) =>
    a.provider === "shared" ? true : a.oauthApp === "builtin" ? !!mail.boot?.builtin[a.provider] : a.provider === "google" ? !!mail.boot?.googleClientId : !!mail.boot?.clientId;
</script>

<div data-testid="accounts" class="space-y-2">
  <ul class="space-y-1">
    {#each rows as a (a.id)}
      <li data-testid="account-row" data-email={a.email} data-shared={!!a.sharedVia} class={["flex items-center gap-2 text-sm", a.sharedVia && "pl-4"]}>
        <span class={["size-2 shrink-0 rounded-full", mail.accountColor(a.id)]}></span>
        <span class="w-14 shrink-0 text-xs text-ink-500">{a.sharedVia ? "Shared" : a.provider === "google" ? "Gmail" : "Microsoft"}</span>
        <span class="min-w-0 flex-1 truncate text-ink-100">
          {a.email}
          {#if !a.sharedVia && a.oauthApp === "custom" && mail.boot?.builtin[a.provider as "microsoft" | "google"]}<span data-testid="account-own-app" class="text-ink-500"> · your app</span>{/if}
          {#if a.displayName}<span class="text-ink-500"> · {a.displayName}</span>{/if}
          {#if !a.signedIn}<span class="text-warning"> · signed out</span>{/if}
        </span>
        {#if reconnecting === a.id}
          <span data-testid="account-reconnecting" class="text-xs text-ink-300">Finish in your browser…</span>
          <button onclick={() => api.cancelSignIn()} class="text-xs text-ink-500 hover:text-ink-100">Cancel</button>
        {:else}
          {#if !a.sharedVia}
            <button
              data-testid="account-reconnect"
              onclick={() => reconnect(a.id)}
              disabled={reconnecting !== null || busy}
              title="Sign in to this account again, keeping its mail"
              class={["text-xs disabled:opacity-40", a.signedIn ? "text-ink-500 hover:text-ink-100" : "text-warning hover:text-ink-100"]}
            >
              {a.signedIn ? "Reconnect" : "Sign in again"}
            </button>
          {/if}
          {#if choosing === a.id}
            <span data-testid="account-signout-choice" class="flex items-center gap-2 text-xs">
              <span class="text-ink-500">{a.sharedVia ? "Remove from:" : "Sign out on:"}</span>
              <button data-testid="account-signout-here" onclick={() => signOut(a.id)} class="text-ink-300 hover:text-danger">This PC only</button>
              <button data-testid="account-signout-everywhere" onclick={() => signOut(a.id, true)} class="text-ink-300 hover:text-danger">Everywhere</button>
              <button onclick={() => (choosing = null)} class="text-ink-500 hover:text-ink-100">Cancel</button>
            </span>
          {:else if a.signedIn || a.sharedVia}
            <button
              data-testid="account-signout"
              onclick={() => (settingsSync.on ? (choosing = a.id) : signOut(a.id))}
              title={a.sharedVia ? "Take it out of PeetMail. Mail you snoozed goes back to its inbox." : undefined}
              class="text-xs text-ink-500 hover:text-danger">{a.sharedVia ? "Remove" : "Sign out"}</button
            >
          {/if}
        {/if}
      </li>
    {/each}
  </ul>
  {#if mail.elsewhere.length}
    <div data-testid="accounts-elsewhere" class="pt-2">
      <p class="text-xs text-ink-500">On your other PCs (settings sync):</p>
      <ul class="mt-1 space-y-1">
        {#each mail.elsewhere as a (`${a.provider}:${a.email}`)}
          <li data-testid="synced-account" data-email={a.email} class="flex items-center gap-2 text-sm">
            <span class="size-2 shrink-0 rounded-full border border-ink-500"></span>
            <span class="w-14 shrink-0 text-xs text-ink-500">{a.provider === "shared" ? "Shared" : a.provider === "google" ? "Gmail" : "Microsoft"}</span>
            <span class="min-w-0 flex-1 truncate text-ink-300">
              {a.email}
              {#if a.displayName}<span class="text-ink-500"> · {a.displayName}</span>{/if}
              <span class="text-ink-500"> · not {a.provider === "shared" ? "" : "signed in "}on this PC</span>
            </span>
            <button
              data-testid="synced-account-signin"
              onclick={() => signInElsewhere(a)}
              disabled={busy || reconnecting !== null || !canUse(a)}
              title={canUse(a) ? "" : "It signs in with your own app: set it up under Advanced first"}
              class="text-xs text-accent hover:opacity-80 disabled:opacity-40">{a.provider === "shared" ? "Add" : "Sign in"}</button
            >
            <button data-testid="synced-account-dismiss" onclick={() => dismiss(a)} title="Stop suggesting it on this PC" class="text-xs text-ink-500 hover:text-ink-100">Hide</button>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
  {#if error}<p data-testid="account-error" class="text-xs text-danger">{error}</p>{/if}
  {#if addingShared && owners.length}
    <SharedMailboxForm {owners} onclose={() => (addingShared = false)} />
  {/if}
  <div class="flex flex-wrap items-center gap-3">
    {#if busy}
      <span data-testid="account-adding" class="text-xs text-ink-300">Finish signing in in your browser…</span>
      <button onclick={() => api.cancelSignIn()} class="text-xs text-ink-500 hover:text-ink-100">Cancel</button>
    {:else}
      <button data-testid="account-add" onclick={() => add("microsoft")} class="rounded-md border border-ink-700 px-2.5 py-1 text-xs text-ink-300 hover:text-ink-100">
        + Add Microsoft account
      </button>
      <button
        data-testid="account-add-google"
        onclick={() => add("google")}
        disabled={!mail.boot?.builtin.google && !mail.boot?.googleClientId}
        title={mail.boot?.builtin.google || mail.boot?.googleClientId ? "" : "Set up a Google app under Advanced first"}
        class="rounded-md border border-ink-700 px-2.5 py-1 text-xs text-ink-300 hover:text-ink-100 disabled:opacity-40"
      >
        + Add Google account
      </button>
      {#if owners.length && !addingShared}
        <button data-testid="shared-add" onclick={() => (addingShared = true)} class="rounded-md border border-ink-700 px-2.5 py-1 text-xs text-ink-300 hover:text-ink-100">
          + Add shared mailbox
        </button>
      {/if}
    {/if}
  </div>
  <p class="text-xs text-ink-500">
    All accounts share one inbox. Reconnect signs in again without losing anything (for an expired sign-in or a new permission). Signing out removes that account's cached mail from this PC. Use <code>account:work</code> in search or a split to
    see one account.
  </p>
</div>
