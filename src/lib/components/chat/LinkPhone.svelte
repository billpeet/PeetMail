<script lang="ts">
  // Links a phone: what that means first, then the code to scan with it.
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { bridgeApi, SERVICES, type ChatBridge } from "#lib/chat.js";

  const name = $derived(SERVICES[chat.linkFor].name);
  const phone = $derived(SERVICES[chat.linkFor].phone!);

  let asked = $state(false);
  let go: HTMLButtonElement | undefined = $state();

  /** It's linked to the chat bridge, for all the user's PCs. */
  let shared = $state(false);

  onMount(() => {
    go?.focus();
    bridgeApi.status().then((b) => (shared = b.paired), () => {});
    // PeetMail may have just started, and not know of the bridge yet.
    const bridge = listen<ChatBridge>("chat-bridge", (e) => (shared = e.payload.paired));
    return () => {
      bridge.then((stop) => stop());
      chat.cancelLink();
    };
  });

  function start() {
    asked = true;
    chat.startLink();
  }
</script>

<div data-testid="chat-link" role="presentation" class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 grid place-items-center overflow-y-auto bg-black/60 p-6">
  <div role="dialog" aria-label="Link {name}" class="w-[440px] space-y-4 rounded-xl border border-ink-700 bg-ink-900 p-6 text-sm text-ink-300 shadow-2xl">
    <h2 class="text-lg font-semibold text-ink-100">Link {name}</h2>
    {#if chat.link?.state === "failed"}
      <p data-testid="chat-link-error" class="text-danger select-text">{chat.link.error}</p>
    {:else if !asked}
      {#if shared}
        <p data-testid="chat-link-shared">Your phone is linked to your chat bridge, which all your PCs share: it takes one place among your linked devices, and each PC gets your chats. Your phone {chat.linkFor === "signal" ? "can send" : "sends"} your {chat.linkFor === "signal" ? "" : "recent "}messages along.</p>
      {:else}
        <p>{phone.about}</p>
      {/if}
      <p class="rounded-md border border-ink-700 bg-ink-950 p-3">{phone.risk}</p>
    {:else}
      <ol class="list-decimal space-y-1 pl-5">
        {#each phone.steps as step (step)}
          <li>{#each step.split("**") as part, i (i)}{#if i % 2}<strong>{part}</strong>{:else}{part}{/if}{/each}</li>
        {/each}
      </ol>
      <!-- White in every theme: a phone reads dark on light. -->
      <div class={["mx-auto grid size-64 place-items-center rounded-lg", chat.link?.path ? "bg-white" : "bg-ink-900"]}>
        {#if chat.link}
          <svg data-testid="chat-link-code" viewBox="0 0 {chat.link.size} {chat.link.size}" role="img" aria-label="Code to scan with your phone" shape-rendering="crispEdges" class="size-full"><path d={chat.link.path} fill="#000" /></svg>
        {:else}
          <span class="text-ink-400">Getting a code…</span>
        {/if}
      </div>
      <p class="text-ink-500">{phone.after}</p>
    {/if}
    <div class="flex justify-end gap-2">
      <button data-testid="chat-link-cancel" onclick={() => (chat.overlay = null)} class="rounded-md px-3 py-1.5 text-ink-300 hover:text-ink-100">Cancel</button>
      {#if !asked || chat.link?.state === "failed"}
        <button data-testid="chat-link-start" bind:this={go} onclick={start} class="rounded-md bg-accent px-4 py-1.5 font-medium text-ink-950">{asked ? "Try again" : "Show the code"}</button>
      {/if}
    </div>
  </div>
</div>
