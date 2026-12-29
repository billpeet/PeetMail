<script lang="ts">
  // Snooze (h): pick a preset with ↑/↓ or type a time ("fri 2pm", "in 3 hours"); Enter
  // snoozes. Shared by mail and chat, which say what's snoozed and what to do with the time,
  // and by the "no reply" reminder (H), which has its own presets and can be removed.
  import { onMount, type Snippet } from "svelte";
  import { AlarmClock } from "@lucide/svelte";
  import { formatSendAt } from "#lib/format.js";
  import { parseSendTime } from "#lib/quickAdd.js";
  import { snoozePresets, type SnoozePreset } from "#lib/snooze.js";

  type Props = {
    target: string;
    /** After the keys at the bottom. */
    note?: Snippet;
    presets?: SnoozePreset[];
    prompt?: string;
    verb?: string;
    onchoose: (at: Date) => void;
    /** Offers to remove what's set. */
    onremove?: () => void;
    onclose: () => void;
  };
  let { target, note, presets = snoozePresets(), prompt = "Snooze until…", verb = "snooze", onchoose, onremove, onclose }: Props = $props();

  let text = $state("");
  let active = $state(0);
  let input: HTMLInputElement | undefined = $state();
  const options = $derived<{ id: string; label: string; at: Date | null }[]>([...(onremove ? [{ id: "remove", label: "Remove the reminder", at: null }] : []), ...presets]);
  const choose = (o: { at: Date | null }) => (o.at ? onchoose(o.at) : onremove?.());
  const typed = $derived(text.trim() ? parseSendTime(text) : null);

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      active = (active + (e.key === "ArrowDown" ? 1 : options.length - 1)) % options.length;
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (typed?.ok) onchoose(typed.at);
      else if (!typed) choose(options[active]);
    }
  }

  onMount(() => input?.focus());
</script>

<div
  data-testid="snooze"
  onclick={(e) => e.target === e.currentTarget && onclose()}
  role="presentation"
  class="dialog-backdrop fixed inset-x-0 top-(--chrome-top) bottom-0 z-30 flex justify-center bg-black/50 pt-[15vh]"
>
  <div class="dialog-sheet h-fit w-[460px] overflow-hidden rounded-xl border border-ink-700 bg-ink-900 shadow-2xl">
    <div class="flex items-center gap-3 border-b border-ink-800 px-4">
      <AlarmClock size={18} class="shrink-0 text-accent" />
      <input
        data-testid="snooze-input"
        bind:this={input}
        bind:value={text}
        {onkeydown}
        placeholder="{prompt} (fri 2pm, in 3 hours)"
        spellcheck="false"
        autocomplete="off"
        class="w-full bg-transparent py-3 text-sm text-ink-100 outline-none select-text"
      />
    </div>
    <p data-testid="snooze-target" class="truncate border-b border-ink-800 px-4 py-2 text-xs text-ink-500">{target}</p>
    {#if typed}
      <div class="px-4 py-3 text-sm">
        {#if typed.ok}
          <p data-testid="snooze-when" class="text-accent">{verb === "snooze" ? "Until " : ""}{formatSendAt(typed.at.toISOString())}</p>
        {:else}
          <p data-testid="snooze-hint" class="text-ink-500">{typed.reason}</p>
        {/if}
      </div>
    {:else}
      <ul class="py-1">
        {#each options as p, i (p.id)}
          <li>
            <button
              data-testid="snooze-preset"
              data-id={p.id}
              onclick={() => choose(p)}
              onmousemove={() => (active = i)}
              class={["flex w-full justify-between px-4 py-2 text-left text-sm", i === active ? "bg-ink-800 text-ink-100" : "text-ink-300"]}
            >
              <span>{p.label}</span>
              <span class="text-ink-500">{p.at ? formatSendAt(p.at.toISOString()) : ""}</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
    <div class="key-hints border-t border-ink-800 px-4 py-2 text-xs text-ink-500">
      <kbd>↑</kbd> <kbd>↓</kbd> choose · <kbd>Enter</kbd> {verb} · <kbd>Esc</kbd> cancel{#if note}{" "}{@render note()}{/if}
    </div>
  </div>
</div>
