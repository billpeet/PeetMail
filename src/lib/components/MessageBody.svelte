<script lang="ts" module>
  import { api } from "#lib/api.js";

  /** Last measured content height per message, so reopening reserves the right space at once. */
  const measured = new Map<number, number>();
  /** The zoom they were measured at. */
  let measuredAt = 100;
  /** At another zoom they'd leave too much room, which a page then keeps: it's never shorter
   * than its frame. */
  function forgetHeights(zoom: number) {
    if (zoom === measuredAt) return;
    measured.clear();
    measuredAt = zoom;
  }

  /**
   * Bodies with remote images inlined, by message (in-flight requests included). A re-render
   * (the thread refreshing after it's marked read, a sync) reuses them instead of fetching
   * every image again. Small: these carry whole images.
   */
  const withImages = new Map<number, Promise<string>>();
  function bodyWithImages(id: number): Promise<string> {
    let p = withImages.get(id);
    if (!p) {
      p = api.getMessageBodyWithImages(id);
      p.catch(() => withImages.delete(id));
      withImages.set(id, p);
      if (withImages.size > 10) withImages.delete(withImages.keys().next().value!);
    }
    return p;
  }
</script>

<script lang="ts">
  // Renders sanitized HTML in a sandboxed iframe: no scripts (mailFrame.ts), no remote
  // loads (CSP inherited by srcdoc), no IPC access. The parent still handles link
  // clicks and forwards keystrokes so shortcuts keep working after clicking into mail.
  import { onDestroy, untrack } from "svelte";
  import { find } from "#lib/find.svelte.js";
  import { getBody, peekBody } from "#lib/bodies.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import { layout } from "#lib/layout.svelte.js";
  import { isMailto } from "#lib/mailto.js";
  import { fitScale } from "#lib/fit.js";
  import { pageSwipe } from "#lib/gestures.js";
  import { foldQuote } from "#lib/quotes.js";
  import { FRAME_SANDBOX, frameDocument } from "#lib/mailFrame.js";
  import { shownBodies } from "#lib/print.js";
  import { wheelZoom } from "#lib/zoom.js";

  // `images`: fetch remote images through Rust and inline them (press i in the reader, or
  // always, for senders you've said so about). `sender`: whose mail it is, to offer that for.
  // `foldable`: what it quotes is in the conversation too, so fold it; `quotes`: show it (q).
  let { messageId, images = false, foldable = false, quotes = false, sender = null }: { messageId: number; images?: boolean; foldable?: boolean; quotes?: boolean; sender?: string | null } = $props();

  // The iframe stays invisible until its content has been measured, then appears at full
  // height in one step. Cached bodies are read synchronously, so they skip the placeholder.
  let html = $state<string | null>(untrack(() => peekBody(messageId) ?? null));
  let error = $state<string | null>(null);
  let frame: HTMLIFrameElement | undefined = $state();
  let height = $state(untrack(() => (forgetHeights(mail.zoom), measured.get(messageId) ?? 0)));
  let ready = $state(false);
  let shownFor: number | null = null;
  /** How far a body laid out wider than the frame was shrunk to fit it (phones only). */
  let scale = $state(1);

  /** Shows or hides the folded quote, once the body is there (if it has one). */
  let showQuote: ((on: boolean) => void) | null = null;
  let quoteShown = false;
  $effect(() => {
    quoteShown = quotes;
    // Only q runs this: showing it measures the height, and a new height mustn't undo a click.
    untrack(() => showQuote?.(quoteShown));
  });

  $effect(() => {
    const id = messageId;
    const withImages = images;
    error = null;
    if (shownFor !== id) {
      // A different message: drop the old content. The text shows without its images until the
      // version with them arrives, so reading never waits for them and nothing collapses.
      html = peekBody(id) ?? null;
      height = measured.get(id) ?? 0;
      ready = false;
    }
    const current = () => id === messageId && withImages === images;
    // The text is there: not getting its images is no reason to take it away.
    const failed = (e: unknown) => {
      if (!current() || html !== null) return;
      error = String(e);
      find.settle(id);
    };
    if (!withImages) {
      getBody(id).then((h) => current() && (html = h), failed);
      return;
    }
    let done = false;
    getBody(id).then((h) => current() && !done && html === null && (html = h), () => {});
    bodyWithImages(id).then((h) => {
      done = true;
      if (current()) html = h;
    }, failed);
  });
  // `frame` itself may be unbound by then.
  let found: HTMLIFrameElement | undefined;
  let printed: HTMLElement | undefined;
  onDestroy(() => {
    find.remove(messageId, found);
    if (printed && shownBodies.get(messageId) === printed) shownBodies.delete(messageId);
  });

  /** Lays the body out again at another zoom, once it's there. */
  let rezoom: (() => void) | null = null;
  $effect(() => {
    void mail.zoom;
    untrack(() => rezoom?.());
  });

  const BASE_STYLE = `
    html { color-scheme: light; }
    body { margin: 0; padding: 20px 24px; font: 14px/1.55 "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif;
           color: #1a1a1f; background: #fff; overflow-wrap: anywhere; }
    img { max-width: 100%; height: auto; }
    table { max-width: 100%; }
    blockquote { margin: 0 0 0 0.5em; padding-left: 0.75em; border-left: 2px solid #d4d4dc; color: #555; }
    a { color: #3b4fd8; }`;
  // A phone has no room to spare around the mail.
  const COMPACT_STYLE = `body { padding: 12px; font-size: 15px; }`;

  // Remote images are blocked by the CSP anyway, but each blocked <img> still costs a
  // request attempt, a CSP violation and an error event: ~120ms for a 300-image newsletter.
  // Parking the URL in another attribute keeps the layout (width/height stay) for free.
  const neutralize = (h: string) => h.replace(/(<img\b[^>]*?)\ssrc="(https?:[^"]*)"/gi, '$1 data-remote-src="$2"');

  const srcdoc = $derived(
    html === null
      ? ""
      : frameDocument(`${BASE_STYLE}${layout.compact ? COMPACT_STYLE : ""}`, neutralize(html)),
  );

  function onload() {
    const doc = frame?.contentDocument;
    if (!doc?.body) return;
    const id = messageId;
    // Mail laid out for a 600px+ screen (newsletters, receipts) is zoomed out to the
    // frame's width on a phone, as a phone's browser would, instead of scrolling sideways.
    // Zooming the body (not the root) lets the root's height include the zoom.
    const fitWidth = () => {
      const zoom = mail.zoom / 100;
      // How it fits is about its own size: the zoom comes on top, or it would only undo it.
      doc.body.style.zoom = "";
      if (layout.compact) scale = fitScale(doc.documentElement.clientWidth, doc.documentElement.scrollWidth);
      if (zoom * scale !== 1) doc.body.style.zoom = String(zoom * scale);
    };
    const fit = () => {
      height = doc.documentElement.scrollHeight;
      measured.set(id, height);
    };
    rezoom = () => {
      if (!frame) return;
      forgetHeights(mail.zoom);
      const box = frame.closest<HTMLElement>("[data-testid=reader]");
      const [was, top] = [frame.offsetHeight, box?.scrollTop ?? 0];
      /** How much of it is above what you see. */
      const above = box ? Math.min(Math.max(box.getBoundingClientRect().top - frame.getBoundingClientRect().top, 0), was) : 0;
      fitWidth();
      // The page is never shorter than its frame, so it's measured without one.
      frame.style.height = "0";
      fit();
      frame.style.height = `${height}px`;
      // You stay at the same words.
      if (box && was) box.scrollTop = top + above * (height / was - 1);
    };
    showQuote = null;
    const quote = foldable ? foldQuote(doc.body) : null;
    if (quote) {
      const { button, show } = quote;
      button.dataset.testid = "quote-toggle";
      // Inline, so the sender's styles can't reach it.
      button.style.cssText = "all:unset;display:block;margin:8px 0;padding:0 8px;border-radius:4px;background:#e8e8ee;color:#555;font:10px/16px sans-serif;letter-spacing:1px;cursor:pointer";
      // The keyboard stays where it was.
      button.addEventListener("mousedown", (e) => e.preventDefault());
      // It may have ended up inside one of the sender's links: the click is only ours.
      button.addEventListener("click", (e) => {
        e.preventDefault();
        e.stopPropagation();
        showQuote?.(!quoteShown);
      });
      showQuote = (on) => {
        quoteShown = on;
        show(on);
        fitWidth();
        // The page is never shorter than its frame, so only the body says how much went.
        height = Math.ceil(doc.body.getBoundingClientRect().height);
        measured.set(id, height);
        find.changed(); // only what shows is searched
      };
      show(quoteShown);
    }
    fitWidth();
    // Late images can widen it, and turning the phone changes the room it has.
    for (const img of Array.from(doc.images)) img.addEventListener("load", () => (fitWidth(), fit()));
    let width = frame!.clientWidth;
    new ResizeObserver(() => {
      if (!frame || frame.clientWidth === width) return; // its own height changing isn't a reason
      width = frame.clientWidth;
      fitWidth();
      fit();
    }).observe(frame!);
    fit();
    ready = true;
    shownFor = id;
    new ResizeObserver(fit).observe(doc.body);
    found = frame!;
    printed = doc.body;
    shownBodies.set(id, printed);
    doc.addEventListener("wheel", wheelZoom((by) => mail.zoomBy(by)), { passive: false });
    find.add(id, found, doc.body);

    doc.addEventListener("click", (e) => {
      const a = (e.target as Element | null)?.closest?.("a[href]");
      if (!a) return;
      e.preventDefault();
      const href = a.getAttribute("href") ?? "";
      if (isMailto(href)) mail.composeMailto(href);
      else if (/^https?:/i.test(href)) api.openExternal(href);
    });
    doc.addEventListener("keydown", keymap.handle);
    // Touches in here never reach the reader (another document): a flick across the mail
    // is handed up as `pm-swipe`, so swiping to the next conversation works over it too.
    let touch: { x: number; y: number; at: number } | null = null;
    doc.addEventListener("touchstart", (e) => {
      touch = e.touches.length === 1 ? { x: e.touches[0].clientX, y: e.touches[0].clientY, at: e.timeStamp } : null;
    }, { passive: true });
    doc.addEventListener("touchend", (e) => {
      const t = touch;
      touch = null;
      if (!t || !layout.compact || !frame) return;
      const end = e.changedTouches[0];
      const dir = pageSwipe(end.clientX - t.x, end.clientY - t.y, e.timeStamp - t.at);
      if (dir) frame.dispatchEvent(new CustomEvent("pm-swipe", { bubbles: true, detail: dir }));
    }, { passive: true });
  }
</script>

{#if error}
  <p data-testid="message-body-error" class="px-6 py-4 text-sm text-danger select-text">Couldn't load this message: {error}</p>
{:else if html === null}
  <div data-testid="message-body-loading" style:height="{height || 64}px" class="animate-pulse rounded bg-white/90"></div>
{:else}
  {#if !images && /src="https?:/i.test(html)}
    <p data-testid="images-blocked" class="mb-1 px-1 text-xs text-ink-500">
      Remote images hidden.
      <button data-testid="load-images" onclick={() => (mail.imagesFor = mail.threadFor)} class="text-accent hover:underline">Load images</button>{#if !layout.compact}{" "}or press <kbd>i</kbd>{/if}.
      {#if sender}<button data-testid="always-load-images" onclick={() => mail.toggleSenderImages(sender)} class="text-accent hover:underline">Always load from {sender.toLowerCase()}</button>{/if}
    </p>
  {/if}
  <iframe
    bind:this={frame}
    title="Message body"
    data-testid="message-body"
    sandbox={FRAME_SANDBOX}
    {srcdoc}
    {onload}
    style:height="{height}px"
    style:visibility={ready ? "visible" : "hidden"}
    data-ready={ready}
    data-scale={scale < 1 ? scale.toFixed(2) : undefined}
    class="block w-full rounded border-0 bg-white"
  ></iframe>
{/if}
