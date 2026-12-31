<script lang="ts">
  // An attachment, shown in PeetMail: images, PDFs and text. Other files say what they are, with
  // Save and Open, so the keyboard reaches every one.
  import { onDestroy, onMount } from "svelte";
  import { ChevronLeft, ChevronRight, Download, ExternalLink, File, Files, X } from "@lucide/svelte";
  import { decodeText, imageType, MAX_PREVIEW, previewKind } from "#lib/attachmentKinds.js";
  import { openInApp, save, saveAll, viewer } from "#lib/attachments.svelte.js";
  import { fileSize } from "#lib/format.js";
  import { layout } from "#lib/layout.svelte.js";
  import { wheelZoom } from "#lib/zoom.js";
  import PdfPages from "./PdfPages.svelte";

  type Shown = { kind: "image"; url: string } | { kind: "pdf"; data: ArrayBuffer } | { kind: "text"; text: string; cut: boolean };

  const item = $derived(viewer.item);
  const kind = $derived(item ? previewKind(item.name, item.contentType) : null);
  let shown = $state.raw<Shown | null>(null);
  let error = $state<string | null>(null);
  let scroller: HTMLDivElement | undefined = $state();
  let dialog: HTMLDivElement | undefined = $state();

  const dataUrl = (bytes: ArrayBuffer, type: string) =>
    new Promise<string>((done, fail) => {
      const r = new FileReader();
      r.onload = () => done(r.result as string);
      r.onerror = () => fail(r.error);
      r.readAsDataURL(new Blob([bytes], { type }));
    });

  $effect(() => {
    const [id, a, as] = [viewer.messageId, item, kind];
    shown = null;
    error = null;
    if (id === null || !a || !as) return;
    if (a.size > MAX_PREVIEW) {
      error = "It's too large to show here. Save it, or open it in its own app.";
      return;
    }
    let stale = false;
    (async () => {
      try {
        const bytes = await viewer.bytes(id, a);
        const next: Shown =
          as === "image" ? { kind: as, url: await dataUrl(bytes, imageType(a.name, a.contentType)) }
          : as === "pdf" ? { kind: as, data: bytes }
          : { kind: as, ...decodeText(new Uint8Array(bytes)) };
        if (!stale) shown = next;
      } catch (e) {
        if (!stale) error = String(e);
      }
    })();
    return () => (stale = true);
  });
  // Another file starts at its top.
  $effect(() => {
    void item;
    scroller?.scrollTo(0, 0);
  });

  // The space bar, Page Down and the arrows scroll it at once.
  onMount(() => {
    const before = document.activeElement;
    scroller?.focus();
    // Back to where you were: the attachment, or the message.
    return () => before instanceof HTMLElement && before.isConnected && before.focus({ preventScroll: true });
  });
  onDestroy(() => viewer.forget());
  /** Tab stays in here: what's behind can't be seen. */
  function keepFocus(e: KeyboardEvent) {
    if (e.key !== "Tab" || !dialog) return;
    const stops = Array.from(dialog.querySelectorAll<HTMLElement>("button, [tabindex='0']"));
    const at = stops.indexOf(document.activeElement as HTMLElement);
    e.preventDefault();
    stops[(at + (e.shiftKey ? -1 : 1) + stops.length) % stops.length]?.focus();
  }
  $effect(() => {
    const el = scroller;
    if (!el) return;
    const wheel = wheelZoom((by) => viewer.zoomBy(by));
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  });

  function openIt() {
    if (viewer.messageId !== null && item) void openInApp(viewer.messageId, item);
  }
  /** The second half of a double-click on the attachment, which this covers by now. */
  function secondClick(e: PointerEvent) {
    if (!viewer.isSecondClick(e)) return;
    e.preventDefault();
    openIt();
    viewer.close();
  }
</script>

{#snippet button(testid: string, label: string, keys: string, run: () => void, Icon: typeof X)}
  <button data-testid={testid} title={keys && !layout.compact ? `${label} (${keys})` : label} aria-label={label} onclick={run} class="icon-btn {layout.compact ? 'size-11' : ''}"><Icon size={layout.compact ? 20 : 17} /></button>
{/snippet}

{#if item}
  <div bind:this={dialog} data-testid="attachment-viewer" data-kind={kind ?? "none"} role="dialog" aria-modal="true" aria-label={item.name} tabindex="-1" onpointerdowncapture={secondClick} onkeydown={keepFocus} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex flex-col bg-ink-950">
    <div class="flex h-12 shrink-0 items-center gap-1 border-b border-ink-800 bg-chrome px-3">
      <span data-testid="attachment-viewer-name" class="min-w-0 truncate text-sm font-medium text-ink-100 select-text">{item.name}</span>
      <span class="ml-2 shrink-0 text-xs text-ink-500">{fileSize(item.size)}</span>
      <span class="ml-auto"></span>
      {#if viewer.items.length > 1}
        {@render button("attachment-prev", "Previous attachment", "←", () => viewer.step(-1), ChevronLeft)}
        <span data-testid="attachment-position" class="shrink-0 text-xs text-ink-500 tabular-nums">{viewer.index + 1} of {viewer.items.length}</span>
        {@render button("attachment-next", "Next attachment", "→", () => viewer.step(1), ChevronRight)}
        <span class="mx-1 h-5 w-px bg-ink-700"></span>
      {/if}
      {@render button("attachment-viewer-save", "Save to Downloads", "S", () => save(viewer.messageId!, item, " to Downloads"), Download)}
      {#if viewer.items.length > 1}{@render button("attachment-viewer-save-all", "Save all to Downloads", "D", () => saveAll(viewer.messageId!), Files)}{/if}
      {@render button("attachment-viewer-open", "Open in its app", "O", openIt, ExternalLink)}
      {@render button("attachment-viewer-close", "Close", "Esc", () => viewer.close(), X)}
    </div>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div bind:this={scroller} tabindex="0" role="region" aria-label="Attachment" class="flex min-h-0 flex-1 overflow-auto outline-none">
      {#if error}
        <p data-testid="attachment-viewer-error" class="m-auto max-w-md px-6 text-center text-sm text-ink-300 select-text">{error}</p>
      {:else if !kind}
        <div data-testid="attachment-no-preview" class="m-auto flex max-w-md flex-col items-center gap-3 px-6 text-center text-sm text-ink-300">
          <File size={40} class="text-ink-500" />
          <p>PeetMail can't show this kind of file. Open it in its own app, or save it.</p>
        </div>
      {:else if !shown}
        <p class="m-auto text-sm text-ink-500">Loading…</p>
      {:else if shown.kind === "image"}
        <img
          data-testid="attachment-image"
          src={shown.url}
          alt={item.name}
          onerror={() => (error = "PeetMail can't show this image. It may be damaged; try opening it in its own app.")}
          style:zoom={viewer.zoom / 100}
          style:max-width="{viewer.zoom}%"
          style:max-height="{viewer.zoom}%"
          class="m-auto shrink-0 object-contain"
        />
      {:else if shown.kind === "pdf"}
        <PdfPages data={shown.data} zoom={viewer.zoom} {scroller} onfail={(why) => (error = why)} />
      {:else}
        <div class="w-full">
          {#if shown.cut}<p data-testid="attachment-cut" class="border-b border-ink-800 px-6 py-2 text-xs text-ink-500">Only the start is shown: it's a long file. Open it to see the rest.</p>{/if}
          <pre data-testid="attachment-text" style:font-size="{(13 * viewer.zoom) / 100}px" class="px-6 py-4 font-mono leading-relaxed break-words whitespace-pre-wrap text-ink-100 select-text">{shown.text}</pre>
        </div>
      {/if}
    </div>
  </div>
{/if}
