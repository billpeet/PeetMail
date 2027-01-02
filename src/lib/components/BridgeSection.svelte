<script lang="ts">
  // Settings → Chat bridge (docs/user/chat-bridge.md): adding the one linked device that all
  // the user's PCs share, how it is, pairing it again, and removing it. And adding the messages
  // only this PC has from before it.
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { bridgeApi, bridgeLine, olderCount, type ChatBridge, type Older } from "#lib/chat.js";
  import { mail } from "#lib/mail.svelte.js";
  import SettingRow from "./SettingRow.svelte";
  import SettingsCard from "./SettingsCard.svelte";

  let bridge = $state.raw<ChatBridge | null>(null);
  let older = $state.raw<Older[] | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let copied = $state(false);
  let notice = $state<string | null>(null);
  let asking = $state<"pair" | "replace" | "remove" | null>(null);
  let brokenInto = $state(false);

  onMount(() => {
    const off = listen<ChatBridge>("chat-bridge", (e) => (bridge = e.payload));
    const offOlder = listen<Older[]>("chat-bridge-older", (e) => (older = e.payload));
    bridgeApi.status().then((b) => (bridge ??= b), (e) => (error = String(e)));
    bridgeApi.older().then((o) => (older ??= o), () => {});
    return () => [off, offOlder].forEach((o) => void o.then((f) => f()));
  });

  async function act(what: () => Promise<unknown>) {
    busy = true;
    error = notice = null;
    try {
      // How it is then comes as an event.
      await what();
      asking = null;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function copy() {
    await navigator.clipboard.writeText(bridge?.code ?? "");
    copied = true;
    setTimeout(() => (copied = false), 2000);
  }

  const lacking = (o: Older) => o.messages + o.pictures > 0;
  function olderHint(o: Older): string {
    if (o.state === "stopping") return o.trouble ?? "Your other PCs get what's been added so far.";
    if (o.state === "adding") return o.trouble ?? "Your other PCs get them once they're all there. You can go on using PeetMail. If you close it, it goes on the next time.";
    if (!lacking(o)) return "This PC has added what it had. Your other PCs get them by themselves.";
    return `This PC has ${olderCount(o)} that aren't on your sync server, so your other PCs may not have them. Add them on the PC that's had WhatsApp the longest. They're encrypted before they go there.`;
  }

  const button = "rounded-md border border-ink-700 px-3 py-1.5 text-sm text-ink-300 hover:text-ink-100 disabled:opacity-50";
  const primary = "rounded-md bg-accent px-3 py-1.5 text-sm font-medium text-ink-950 hover:opacity-90 disabled:opacity-50";
  const danger = "rounded-md border border-danger/60 px-3 py-1.5 text-sm text-danger hover:bg-danger-surface disabled:opacity-50";
</script>

<div class="space-y-7" data-testid="bridge-section" data-state={bridge?.state ?? "loading"}>
  {#if error}
    <p data-testid="bridge-error" class="rounded-md border border-danger/40 bg-danger-surface px-3 py-2 text-sm text-danger select-text">{error}</p>
  {/if}

  {#if notice}
    <p data-testid="bridge-notice" class="rounded-md border border-warning/40 bg-warning-surface px-3 py-2 text-sm text-warning select-text">{notice}</p>
  {/if}

  {#if !bridge || (bridge.state === "connecting" && !bridge.paired)}
    <p class="text-sm text-ink-500">Loading…</p>
  {:else if bridge.state === "off"}
    <SettingsCard title="One link for all your PCs">
      <SettingRow>
        {#snippet block()}
          <div class="space-y-3 text-sm text-ink-300">
            <p>Signal allows five linked devices, and WhatsApp four. A chat bridge is one that all your PCs share: a small program on your own server, beside your sync server.</p>
            <p data-testid="bridge-off">{bridge!.detail}</p>
            <div class="flex justify-end gap-2">
              <button data-testid="bridge-to-sync" class={button} onclick={() => mail.openSettings("sync")}>Go to Sync</button>
            </div>
          </div>
        {/snippet}
      </SettingRow>
    </SettingsCard>
  {:else}
    {#if bridge.code}
      <SettingsCard title="Pairing code">
        <SettingRow>
          {#snippet block()}
            <div class="space-y-3 text-sm text-ink-300">
              <p>Give this to the bridge on your server as <code>PAIRING_CODE</code>, and start it. Keep this page open until it's there.</p>
              <p data-testid="bridge-code" class="max-h-32 overflow-y-auto rounded-md bg-ink-950 px-3 py-2 font-mono text-xs break-all text-ink-100 select-all">{bridge!.code}</p>
              <p class="text-ink-500">Whoever has the code can pass for your bridge, until yours has used it. Copy it straight to your server's settings. After that it's worthless.</p>
              <div class="flex items-center justify-end gap-2">
                <span data-testid="bridge-waiting" class="mr-auto text-ink-500">Waiting for the bridge…</span>
                <button data-testid="bridge-cancel" class={button} disabled={busy} onclick={() => act(bridgeApi.cancel)}>Cancel</button>
                <button data-testid="bridge-copy" class={primary} onclick={copy}>{copied ? "Copied" : "Copy"}</button>
              </div>
            </div>
          {/snippet}
        </SettingRow>
      </SettingsCard>
    {/if}

    {#if !bridge.paired && !bridge.code}
      <SettingsCard title="One link for all your PCs">
        <SettingRow>
          {#snippet block()}
            <div class="space-y-3 text-sm text-ink-300">
              <p>Signal allows five linked devices, and WhatsApp four. A chat bridge is one that all your PCs share: a small program on your own server, beside your sync server. Each PC gets its messages, encrypted, from the sync server.</p>
              <p class="rounded-md border border-ink-700 bg-ink-950 p-3">Your sync server can't read them, but whoever controls the bridge can: it has to open each message to pass it on. So only run it on a machine that's yours.</p>
              <div class="flex justify-end gap-2">
                <button class={button} onclick={() => mail.openHelp("chat-bridge")}>How to set it up</button>
                <button data-testid="bridge-add" class={primary} disabled={busy} onclick={() => act(() => bridgeApi.pair())}>{busy ? "Adding…" : "Add a bridge"}</button>
              </div>
            </div>
          {/snippet}
        </SettingRow>
      </SettingsCard>
    {:else if bridge.paired}
      <SettingsCard>
        <SettingRow label={{ on: "Your chat bridge is connected", away: "Your chat bridge isn't connected", problem: "Something's wrong with your chat bridge" }[bridge.state as string] ?? "Connecting to your chat bridge…"} hint={bridge.detail ?? bridgeLine(bridge)} />
        {#if bridge.fingerprint}
          <SettingRow label="Keys" hint="The same on each of your PCs. If one shows something else, don't trust it: your sync server may have given it old keys.">
            <code data-testid="bridge-fingerprint" class="text-sm text-ink-100 select-text">{bridge.fingerprint}</code>
          </SettingRow>
        {/if}
      </SettingsCard>
      {#if older?.length}
        <SettingsCard title="Older WhatsApp messages">
          {#each older as o (o.accountId)}
            <div data-testid="bridge-older" data-state={o.state}>
              <SettingRow label={o.name} hint={olderHint(o)}>
                {#if o.state === "adding"}
                  <span class="flex items-center gap-3">
                    <span data-testid="bridge-older-progress" class="text-sm text-ink-300 tabular-nums">{Math.min(o.sent, o.total).toLocaleString()} of {o.total.toLocaleString()}</span>
                    <button data-testid="bridge-older-stop" class={button} disabled={busy} title="Your other PCs get what's been added so far" onclick={() => act(() => bridgeApi.olderDo(o.accountId, "stop"))}>Stop</button>
                  </span>
                {:else if o.state === "stopping"}
                  <span class="text-sm text-ink-300">Stopping…</span>
                {:else if lacking(o)}
                  <button data-testid="bridge-older-add" class={primary} disabled={busy} onclick={() => act(() => bridgeApi.olderDo(o.accountId, "add"))}>Add them</button>
                {/if}
              </SettingRow>
            </div>
          {/each}
        </SettingsCard>
      {/if}
      <SettingsCard>
        <SettingRow label="Pair it again" hint="When it has lost its storage, runs somewhere else, or someone may have broken into it. You link your phone again after that. Your PCs keep their messages.">
          {#if asking === "pair"}
            <span class="flex gap-2">
              <button class={button} onclick={() => (asking = null)}>Cancel</button>
              <button data-testid="bridge-pair-confirm" class={primary} disabled={busy} onclick={() => act(() => bridgeApi.pair(brokenInto))}>{busy ? "Making a code…" : "Get a new code"}</button>
            </span>
          {:else}
            <button data-testid="bridge-pair" class={button} disabled={busy || !!bridge.code} onclick={() => ((asking = "pair"), (brokenInto = false))}>Pair again…</button>
          {/if}
          {#snippet block()}
            {#if asking === "pair"}
              <label class="flex items-start gap-2 text-sm text-ink-300">
                <input data-testid="bridge-broken-into" type="checkbox" bind:checked={brokenInto} class="mt-0.5" />
                <span>Someone may have broken into it. Your PCs believe nothing it says from now on. Unlink it on your phone first.</span>
              </label>
            {/if}
          {/snippet}
        </SettingRow>
        <SettingRow label="Replace the keys" hint="When you've lost a PC, or someone may have copied its files. Your phone stays linked, and your PCs keep their messages.">
          {#if asking === "replace"}
            <span class="flex gap-2">
              <button class={button} onclick={() => (asking = null)}>Cancel</button>
              <button data-testid="bridge-replace-confirm" class={primary} disabled={busy} onclick={() => act(bridgeApi.replace)}>{busy ? "Making keys…" : "Replace them"}</button>
            </span>
          {:else}
            <button data-testid="bridge-replace" class={button} disabled={busy || !!bridge.code} onclick={() => (asking = "replace")}>Replace the keys…</button>
          {/if}
          {#snippet block()}
            {#if asking === "replace"}
              <p class="text-sm text-ink-300">Sign the PC out first, under <button class="underline hover:text-ink-100" onclick={() => mail.openSettings("sync")}>Sync</button>, and end its sign-in at your mail providers, such as Microsoft or Google. With either of those it can still get the new keys.</p>
            {:else if bridge?.replacing}
              <p data-testid="bridge-replacing" class="text-sm text-warning">There are new keys. Your bridge gets them as soon as it's connected; until then the old ones still work.</p>
            {/if}
          {/snippet}
        </SettingRow>
        <SettingRow label="Remove it" hint="Unlinks your phone, and deletes the messages on your sync server. Each PC keeps the ones it has. A PC that hasn't got them all by then won't get the rest.">
          {#if asking === "remove"}
            <span class="flex gap-2">
              <button class={button} onclick={() => (asking = null)}>Keep it</button>
              <button data-testid="bridge-remove-confirm" class={danger} disabled={busy} onclick={() => act(async () => (notice = await bridgeApi.remove()))}>{busy ? "Removing…" : "Remove"}</button>
            </span>
          {:else}
            <button data-testid="bridge-remove" class={button} disabled={busy} onclick={() => (asking = "remove")}>Remove…</button>
          {/if}
        </SettingRow>
      </SettingsCard>
    {/if}
  {/if}
</div>
