<script lang="ts">
  // The pages of a PDF, one below the other. Each is drawn when it comes near, and forgotten
  // again when it's far away: a long document would take gigabytes.
  import type { PDFDocumentLoadingTask, PDFDocumentProxy, PDFPageProxy, RenderTask } from "pdfjs-dist";
  import { openPdf, pdfError } from "#lib/pdf.js";

  let { data, zoom, scroller, onfail }: { data: ArrayBuffer; zoom: number; scroller: HTMLElement | undefined; onfail: (why: string) => void } = $props();

  /** The most a page's canvas holds: some webviews draw nothing on larger ones. */
  const MAX_PIXELS = 16_000_000;

  let doc = $state.raw<PDFDocumentProxy | null>(null);
  /** Each page's size in points. The first one's stands in until a page has been looked at. */
  let sizes = $state<{ w: number; h: number }[]>([]);
  let room = $state(0);
  /** Pages that couldn't be drawn. */
  let failed = $state<Record<number, boolean>>({});

  $effect(() => {
    let task: PDFDocumentLoadingTask | undefined;
    let gone = false;
    (async () => {
      try {
        task = await openPdf(data);
        if (gone) return void task.destroy();
        const opened = await task.promise;
        const first = (await opened.getPage(1)).getViewport({ scale: 1 });
        if (gone) return;
        failed = {};
        sizes = Array.from({ length: opened.numPages }, () => ({ w: first.width, h: first.height }));
        doc = opened;
      } catch (e) {
        if (!gone) onfail(pdfError(e));
      }
    })();
    return () => {
      gone = true;
      doc = null;
      void task?.destroy();
    };
  });

  /** As wide as fits, up to a comfortable width to read; then the zoom. */
  const width = $derived(Math.max(100, Math.min(room - 32, 900)) * (zoom / 100));

  const page = (get: () => { doc: PDFDocumentProxy; n: number; width: number }) => (canvas: HTMLCanvasElement) => {
    let near = $state(false);
    let drawing: RenderTask | undefined;
    const seen = new IntersectionObserver(([e]) => (near = e.isIntersecting), { root: scroller, rootMargin: "100% 0px" });
    seen.observe(canvas);
    $effect(() => {
      const { doc, n, width } = get();
      if (!near) {
        canvas.width = canvas.height = 0;
        return;
      }
      let stale = false;
      let p: PDFPageProxy | undefined;
      const drawn = (async () => {
        try {
          p = await doc.getPage(n);
          const natural = p.getViewport({ scale: 1 });
          if (stale) return;
          if (sizes[n - 1].w !== natural.width || sizes[n - 1].h !== natural.height) sizes[n - 1] = { w: natural.width, h: natural.height };
          const wanted = (width / natural.width) * (window.devicePixelRatio || 1);
          const scale = Math.min(wanted, Math.sqrt(MAX_PIXELS / (natural.width * natural.height)));
          const viewport = p.getViewport({ scale });
          canvas.width = Math.floor(viewport.width);
          canvas.height = Math.floor(viewport.height);
          drawing = p.render({ canvas, viewport });
          await drawing.promise;
          if (!stale) canvas.dataset.drawn = "true";
        } catch (e) {
          if (stale || (e as Error)?.name === "RenderingCancelledException") return;
          console.warn(`PDF page ${n}: ${e}`);
          failed[n] = true;
        }
      })();
      return () => {
        stale = true;
        drawing?.cancel();
        delete canvas.dataset.drawn;
        // What it had read of the page, too: pictures of a scan are far larger than the canvas.
        void drawn.then(() => p?.cleanup());
      };
    });
    return () => seen.disconnect();
  };
</script>

<div bind:clientWidth={room} data-testid="pdf" data-pages={doc?.numPages} class="flex min-h-full w-full flex-col items-start gap-4 py-4">
  {#if doc}
    {#each sizes as size, i (i)}
      <!-- In the middle, unless it's wider than the window: then from its left edge on. -->
      <div class="relative mx-auto shrink-0">
      <canvas
        {@attach page(() => ({ doc: doc!, n: i + 1, width }))}
        data-testid="pdf-page"
        aria-label="Page {i + 1} of {sizes.length}"
        style:width="{width}px"
        style:height="{(width * size.h) / size.w}px"
        class="block bg-white shadow-lg"
      ></canvas>
      {#if failed[i + 1]}<p data-testid="pdf-page-error" class="absolute inset-x-4 top-4 rounded bg-danger-surface px-3 py-2 text-center text-sm text-danger">This page can't be shown. Open the file in its own app to see it.</p>{/if}
      </div>
    {/each}
  {:else}
    <p class="m-auto text-sm text-ink-500">Loading…</p>
  {/if}
</div>
