<script lang="ts">
  import { onMount } from "svelte";
  import { installation } from "#lib/installation.svelte.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";

  let dialog: HTMLDialogElement;
  const remove = $derived(installation.mode === "installed");

  onMount(() => {
    installation.init().catch(() => {});
    const available = () => !installation.open && mail.overlay === null;
    return keymap.register([
      { id: "desktop.install", group: "App", label: "Install PeetMail", keys: "", when: () => available() && installation.mode === "portable", run: () => installation.show() },
      { id: "desktop.remove", group: "App", label: "Remove desktop installation", keys: "", when: () => available() && remove, run: () => installation.show() },
      { id: "desktop.confirm", group: "App", label: "Confirm installation change", keys: "", when: () => installation.open, run: () => installation.confirm() },
      { id: "desktop.dismiss", group: "App", label: "Dismiss installation options", keys: "Escape", when: () => installation.open, run: () => installation.dismiss() },
    ]);
  });

  $effect(() => {
    if (installation.open) dialog.showModal();
    else dialog.close();
  });
</script>

<dialog bind:this={dialog} data-testid="installation" aria-labelledby="installation-title"
  oncancel={(e) => { e.preventDefault(); installation.dismiss(); }}
  onkeydown={(e) => e.stopPropagation()}
  class="m-auto w-[440px] max-w-[92vw] rounded-xl border border-ink-700 bg-ink-900 p-6 text-ink-100 shadow-2xl backdrop:bg-black/60">
  <h2 id="installation-title" class="text-lg font-semibold">{remove ? "Remove PeetMail from this desktop?" : "Install PeetMail?"}</h2>
  <p class="mt-2 text-sm leading-relaxed text-ink-300">
    {#if remove}
      PeetMail will quit and remove its installed AppImage, launcher and login shortcut. Your mail, settings, sign-ins and original download will stay on this computer.
    {:else}
      Add PeetMail to your applications menu and reopen it from your home folder. You can delete the downloaded AppImage afterwards or keep using it as a portable app.
    {/if}
  </p>
  {#if installation.error}<p role="alert" class="mt-3 text-sm text-red-300">{installation.error}</p>{/if}
  <div class="mt-6 flex justify-end gap-3 text-sm">
    <button data-testid="installation-dismiss" disabled={installation.busy} onclick={() => installation.dismiss()} class="rounded-md border border-ink-700 px-3 py-2 hover:bg-ink-800">
      {remove ? "Cancel" : "Keep portable"}
    </button>
    <button data-testid="installation-confirm" disabled={installation.busy} onclick={() => installation.confirm()}
      class={["rounded-md px-3 py-2 font-medium disabled:opacity-60", remove ? "bg-red-800 text-white" : "bg-accent text-ink-950"]}>
      {installation.busy ? (remove ? "Removing…" : "Installing…") : (remove ? "Remove and quit" : "Install and reopen")}
    </button>
  </div>
</dialog>
