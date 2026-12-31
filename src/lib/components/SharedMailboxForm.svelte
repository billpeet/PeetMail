<script lang="ts">
  // Adds a shared mailbox (support@, sales@...) under Settings > Accounts. Microsoft can't say
  // which ones you've been given, so you type its address.
  import { tick, untrack } from "svelte";
  import { api, type Account } from "#lib/api.js";
  import { mail } from "#lib/mail.svelte.js";
  import { refusal } from "#lib/people.svelte.js";

  let { owners, onclose }: { owners: Account[]; onclose: () => void } = $props();

  let ownerId = $state(untrack(() => owners[0].id));
  let address = $state("");
  let ownTab = $state(true);
  let adding = $state(false);
  let error = $state<string | null>(null);
  let input = $state<HTMLInputElement>();

  async function add(e: SubmitEvent) {
    e.preventDefault();
    adding = true;
    error = null;
    try {
      const added = await api.addSharedMailbox(ownerId, address, ownTab);
      await mail.init();
      mail.showToast({ text: `${added.email} added. Its mail is on its way.` });
      onclose();
    } catch (err) {
      error = refusal(err);
    } finally {
      adding = false;
    }
    // It was disabled meanwhile, which takes the cursor out of it.
    if (error) {
      await tick();
      input?.focus();
    }
  }

  function cancel() {
    // A sign-in may be waiting in the browser.
    if (adding) void api.cancelSignIn();
    else onclose();
  }

  const field = "min-w-0 rounded-md border border-ink-700 bg-ink-950 px-2.5 py-1.5 text-sm text-ink-100 outline-none select-text focus:border-accent";
</script>

<form data-testid="shared-form" onsubmit={add} class="space-y-3 rounded-md border border-ink-800 p-3">
  <label class="block space-y-1">
    <span class="text-xs text-ink-500">Address of the shared mailbox</span>
    <!-- svelte-ignore a11y_autofocus -->
    <input bind:this={input} data-testid="shared-address" bind:value={address} disabled={adding} autofocus type="text" inputmode="email" placeholder="support@example.com" spellcheck="false" autocomplete="off" class={["w-full", field]} />
  </label>
  {#if owners.length > 1}
    <label class="block space-y-1">
      <span class="text-xs text-ink-500">Open it with</span>
      <select data-testid="shared-owner" bind:value={ownerId} disabled={adding} class={["w-full", field]}>
        {#each owners as o (o.id)}<option value={o.id}>{o.email}</option>{/each}
      </select>
    </label>
  {/if}
  <label class="flex items-start gap-2 text-sm text-ink-300">
    <input data-testid="shared-own-tab" type="checkbox" bind:checked={ownTab} disabled={adding} class="mt-0.5 size-4 shrink-0 accent-accent" />
    <span>Give it its own tab<span class="block text-xs text-ink-500">Otherwise its mail joins your Inbox tab. You can change tabs under Mail → Split inboxes.</span></span>
  </label>
  {#if error}<p data-testid="shared-error" class="text-xs text-danger">{error}</p>{/if}
  <div class="flex items-center gap-3">
    <button data-testid="shared-save" type="submit" disabled={adding || !address.trim()} class="rounded-md bg-accent px-3 py-1 text-xs font-semibold text-ink-950 disabled:opacity-40">Add</button>
    <button data-testid="shared-cancel" type="button" onclick={cancel} class="text-xs text-ink-500 hover:text-ink-100">Cancel</button>
    {#if adding}<span class="text-xs text-ink-300">Opening it… If your browser asks for permission, allow it.</span>{/if}
  </div>
</form>
