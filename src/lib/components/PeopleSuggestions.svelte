<script lang="ts">
  // What drops down under an address field: the people found (people.svelte.ts), or, when a
  // name finds nobody, an offer to look in the account's contacts and organisation too.
  import { BookUser } from "@lucide/svelte";
  import { api, type Account, type Contact } from "#lib/api.js";
  import type { PeopleSearch } from "#lib/people.svelte.js";

  let { people, account, testid, onpick }: { people: PeopleSearch; account: Account | null | undefined; testid: string; onpick: (c: Contact) => void } = $props();

  const from = { mail: "", contacts: "Contacts", directory: "Organisation" };
  /** Has no organisation to look in. */
  const personal = $derived(/@(gmail|googlemail|outlook|hotmail|live|msn)\./i.test(account?.email ?? ""));
</script>

{#if people.list.length}
  <ul data-testid={testid} class="absolute top-full left-0 z-10 mt-1 max-h-80 w-[26rem] max-w-full overflow-y-auto rounded-md border border-ink-700 bg-ink-900 shadow-xl">
    {#each people.list as s, i (s.address)}
      <li>
        <button
          type="button"
          tabindex="-1"
          data-testid="person"
          data-address={s.address}
          data-source={s.source}
          data-active={i === people.active}
          title={s.name ? `${s.name} <${s.address}>` : s.address}
          onmousedown={(e) => {
            e.preventDefault();
            onpick(s);
          }}
          class={["flex w-full items-baseline gap-2 px-3 py-1.5 text-left text-sm", i === people.active ? "bg-ink-800 text-ink-100" : "text-ink-300 hover:bg-ink-800/60"]}
        >
          <!-- A long name leaves room for the address: it tells two people of one name apart. -->
          {#if s.name}<span class="max-w-1/2 shrink-0 truncate">{s.name}</span>{/if}
          <span class={["min-w-0 flex-1 truncate", s.name && "text-ink-500"]}>{s.address}</span>
          {#if from[s.source]}<span class="shrink-0 text-xs text-ink-500">{from[s.source]}</span>{/if}
        </button>
      </li>
    {/each}
  </ul>
{:else if people.asking}
  <div data-testid="people-permission" role="presentation" onmousedown={(e) => e.preventDefault()} class="absolute top-full left-0 z-10 mt-1 w-[26rem] max-w-full space-y-2 rounded-md border border-ink-700 bg-ink-900 p-3 text-sm shadow-xl">
    <p class="flex items-center gap-2 text-ink-100"><BookUser size={14} class="shrink-0 text-ink-500" /> Nobody by that name in your mail</p>
    {#if people.error}
      <p data-testid="people-error" class="text-xs text-danger">{people.error}</p>
    {:else}
      <p class="text-xs text-ink-300">
        PeetMail can look in your {account?.provider === "google" ? "Google" : "Outlook"} contacts{personal ? "" : " and your organisation"} too, if you let it see them. You'll sign in again in your browser; your mail stays as it is.
      </p>
    {/if}
    <div class="flex items-center gap-3">
      {#if people.connecting}
        <span data-testid="people-connecting" class="text-xs text-ink-300">Finish in your browser…</span>
        <button type="button" data-testid="people-cancel" onclick={() => api.cancelSignIn()} class="text-xs text-ink-500 hover:text-ink-100">Cancel</button>
      {:else}
        <button type="button" data-testid="people-allow" onclick={() => people.connect()} class="rounded-md bg-accent px-2.5 py-1 text-xs font-medium text-chrome hover:brightness-110">Look there too</button>
        <button type="button" data-testid="people-not-now" onclick={() => people.decline()} class="text-xs text-ink-500 hover:text-ink-100">Not now</button>
      {/if}
    </div>
  </div>
{/if}
