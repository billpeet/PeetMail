<script lang="ts">
  import type { Attachment } from "#lib/api.js";
  import { previewKind } from "#lib/attachmentKinds.js";
  import { DOUBLE_CLICK_MS, listAttachments, openInApp, save, saveAll, viewer } from "#lib/attachments.svelte.js";
  import { fileSize } from "#lib/format.js";
  import { layout } from "#lib/layout.svelte.js";
  import { Download } from "@lucide/svelte";

  let { messageId }: { messageId: number } = $props();

  let items = $state.raw<Attachment[] | null>(null);

  // The conversation is read again when it's marked read, say, which sets off effects on
  // `messageId` even for the same message. A derived one only changes with its value, so the
  // buttons stay, and the focus with them.
  const current = $derived(messageId);
  $effect(() => {
    const id = current;
    items = null;
    listAttachments(id).then(
      (a) => id === current && (items = a),
      () => id === current && (items = []),
    );
  });

  const where = $derived(layout.compact ? " to Downloads" : "");
  const shows = (a: Attachment) => previewKind(a.name, a.contentType) !== null;

  // What PeetMail can show opens here at once (a second click then opens it in its own app:
  // AttachmentViewer). For the rest a click saves to Downloads and a double-click opens; the
  // click waits out the double-click time, so a double-click doesn't save a copy as well.
  let pendingClick: ReturnType<typeof setTimeout> | undefined;

  function onclick(e: MouseEvent, a: Attachment, i: number) {
    if (shows(a)) return viewer.show(messageId, items!, i, layout.compact ? undefined : e);
    if (layout.compact) return void openInApp(messageId, a); // a phone has no double-click
    clearTimeout(pendingClick);
    pendingClick = setTimeout(() => save(messageId, a), DOUBLE_CLICK_MS);
  }

  function ondblclick(a: Attachment) {
    if (shows(a) || layout.compact) return;
    clearTimeout(pendingClick);
    void openInApp(messageId, a);
  }

  const hint = (a: Attachment) => (layout.compact ? undefined : shows(a) ? "Click to look at it, double-click to open it in its app" : "Click to save to Downloads, double-click to open");
</script>

{#if items?.length}
  <div data-testid="attachments" class="flex flex-wrap items-center gap-2 px-2 pb-2">
    {#each items as a, i (a.id)}
      <span class={["flex items-center rounded-md border border-ink-700 bg-ink-800 text-ink-300", layout.compact ? "text-sm" : "text-xs hover:border-ink-500"]}>
        <button data-testid="attachment" onclick={(e) => onclick(e, a, i)} ondblclick={() => ondblclick(a)} title={hint(a)} class={["flex items-center gap-2 hover:text-ink-100", layout.compact ? "min-h-10 py-1 pr-1 pl-3" : "py-1 pr-1 pl-2.5"]}>
          <span class={layout.compact ? "max-w-52 truncate" : "max-w-96 truncate"}>{a.name}</span>
          <span class={["text-ink-500", layout.compact && "text-xs"]}>{fileSize(a.size)}</span>
        </button>
        <button data-testid="attachment-save" title="Save to Downloads" aria-label="Save {a.name} to Downloads" onclick={() => save(messageId, a, where)} class={["grid place-items-center text-ink-500 hover:text-ink-100", layout.compact ? "size-10" : "size-6"]}><Download size={layout.compact ? 16 : 13} /></button>
      </span>
    {/each}
    {#if items.length > 1}
      <button data-testid="attachments-save-all" title={layout.compact ? undefined : "Save all to Downloads (D)"} onclick={() => saveAll(messageId)} class={["text-accent hover:underline", layout.compact ? "min-h-10 px-2 text-sm" : "px-1 text-xs"]}>Save all</button>
    {/if}
  </div>
{/if}
