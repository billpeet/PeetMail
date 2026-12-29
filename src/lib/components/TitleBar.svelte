<script lang="ts">
  // Custom title bar (the native one is turned off in lib.rs). The bar itself is a drag
  // region (double-click maximises); Windows still handles resize borders and snapping.
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { ChevronDown, ChevronUp, Copy, Diamond, Minus, Search, Square, X } from "@lucide/svelte";
  import { mail } from "#lib/mail.svelte.js";
  import { platform, titleBarStyle } from "#lib/platform.js";

  /** A window other than the main one: its name, in place of the mail view and the palette. */
  let { name = null }: { name?: string | null } = $props();
  const style = titleBarStyle(platform, "__PEETMAIL_CONTROLS__" in window ? window.__PEETMAIL_CONTROLS__ : undefined);
  const win = getCurrentWindow();
  let maximized = $state(false);

  const title = $derived.by(() => {
    if (!mail.account) return "PeetMail";
    if (mail.search !== null) return "Search";
    const tab = mail.splits[mail.splitIndex];
    if (!tab) return "PeetMail";
    return tab.unread ? `${tab.name} (${tab.unread})` : tab.name;
  });

  onMount(() => {
    const sync = async () => (maximized = await win.isMaximized());
    sync();
    const off = win.onResized(sync);
    return () => {
      off.then((f) => f());
    };
  });
</script>

<div data-testid="titlebar" data-tauri-drag-region class="flex h-9 shrink-0 items-center bg-chrome text-xs text-ink-500 select-none">
  <div data-tauri-drag-region class="flex w-40 items-center gap-2 pl-3">
    <!-- The app's mark (src-tauri/icons/source/peetmail.svg without its tile). It ignores the
         pointer so dragging from it still moves the window. -->
    <svg data-testid="titlebar-mark" class="pointer-events-none size-5" viewBox="200 202 640 640" aria-hidden="true">
      <defs>
        <linearGradient id="titlebar-mark-cap" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#bcc1ff" /><stop offset="1" stop-color="#8f97ff" /></linearGradient>
      </defs>
      <rect x="270" y="252" width="168" height="586" rx="84" fill="#5d64cc" />
      <rect x="270" y="252" width="498" height="384" rx="100" fill="#5d64cc" />
      <rect x="270" y="206" width="168" height="586" rx="84" fill="url(#titlebar-mark-cap)" />
      <rect x="270" y="206" width="498" height="384" rx="100" fill="url(#titlebar-mark-cap)" />
      <path d="M 356 304 L 530 432 L 704 304" fill="none" stroke="#1c1c1f" stroke-width="64" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
    <span data-tauri-drag-region class="text-ink-300">PeetMail</span>
  </div>

  <div data-tauri-drag-region class="flex flex-1 justify-center">
    {#if name}<span data-testid="titlebar-title" data-tauri-drag-region class="text-ink-300">{name}</span>{:else}
    <button
      data-testid="titlebar-command"
      onclick={() => mail.account && (mail.overlay = "palette")}
      title="Command palette (Ctrl+K)"
      class="flex w-full max-w-md items-center justify-center gap-2 rounded-md border border-ink-800 bg-ink-950/60 px-3 py-1 text-ink-300 hover:border-ink-700 hover:text-ink-100"
    >
      <Search size={13} />
      <span data-testid="titlebar-title" class="truncate">{title}</span>
    </button>
    {/if}
  </div>

  <div class="controls flex w-40 justify-end self-stretch" data-style={style}>
    <button data-testid="window-minimize" onclick={() => win.minimize()} title="Minimise">
      {#if style === "breeze"}<ChevronDown size={18} />{:else}<Minus size={15} />{/if}
    </button>
    <button data-testid="window-maximize" onclick={() => win.toggleMaximize()} title={maximized ? "Restore" : "Maximise"}>
      {#if style === "breeze"}
        {#if maximized}<Diamond size={14} />{:else}<ChevronUp size={18} />{/if}
      {:else}
        {#if maximized}<Copy size={13} />{:else}<Square size={13} />{/if}
      {/if}
    </button>
    <button data-testid="window-close" onclick={() => win.close()} title="Close" class="close">
      <X size={16} />
    </button>
  </div>
</div>

<style>
  .controls button {
    display: grid;
    place-items: center;
    width: 2.75rem;
  }
  .controls[data-style="windows"] button:hover {
    background: var(--color-ink-800);
    color: var(--color-ink-100);
  }
  .controls[data-style="windows"] .close:hover {
    background: #c42b1c;
    color: white;
  }
  /* Keep the whole button clickable up to the screen edge. Only the highlight is round. */
  .controls:not([data-style="windows"]) button {
    width: 2.25rem;
    color: var(--color-ink-300);
  }
  .controls:not([data-style="windows"]) button::before,
  .controls:not([data-style="windows"]) :global(svg) {
    grid-area: 1 / 1;
  }
  .controls:not([data-style="windows"]) button::before {
    content: "";
    border-radius: 50%;
    width: 1.5rem;
    height: 1.5rem;
    transition: background-color 100ms;
  }
  .controls[data-style="linux"] button::before { background: var(--color-ink-800); }
  .controls[data-style="linux"] button:hover::before { background: var(--color-ink-700); }
  .controls[data-style="breeze"] button { width: 1.875rem; }
  .controls[data-style="breeze"] button::before { width: 1.25rem; height: 1.25rem; }
  .controls[data-style="breeze"] button:hover { color: var(--color-chrome); }
  .controls[data-style="breeze"] button:hover::before { background: var(--color-ink-300); }
  .controls[data-style="breeze"] .close:hover::before { background: #da4453; }
</style>
