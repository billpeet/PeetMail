<script lang="ts">
  // Searching events, in place of the calendar: what you type, and what it finds. Up and down
  // choose, Enter opens, Esc goes back to the calendar.
  import { onMount } from "svelte";
  import { LoaderCircle, Repeat, Search } from "@lucide/svelte";
  import { eventTimes } from "#lib/calendar.svelte.js";
  import { eventSearch } from "#lib/eventSearch.svelte.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import { eventTone } from "#lib/eventTone.js";
  import { names } from "#lib/freeTimes.js";
  import type { CalendarEvent } from "#lib/api.js";
  import CalendarDot from "./CalendarDot.svelte";

  let { onselect }: { onselect: (e: CalendarEvent) => void } = $props();

  let input: HTMLInputElement | undefined = $state();
  let list: HTMLDivElement | undefined = $state();
  // The box has the cursor, but not behind an event's details: their keys would be typed in it.
  $effect(() => {
    void eventSearch.focused;
    if (mail.overlay === null) input?.focus();
    else input?.blur();
  });
  // In the box it handles these itself; here they're for when the cursor is elsewhere.
  onMount(() => {
    const here = () => mail.overlay === null && !mail.composerActive;
    return keymap.register([
      { id: "calendar.search.down", keys: "ArrowDown", label: "Next event found", group: "Calendar", when: here, run: () => eventSearch.move(1) },
      { id: "calendar.search.up", keys: "ArrowUp", label: "Previous event found", group: "Calendar", when: here, run: () => eventSearch.move(-1) },
      { id: "calendar.search.open", keys: "Enter", label: "Open the event found", group: "Calendar", when: () => here() && eventSearch.results.length > 0, run: () => void open(eventSearch.results[eventSearch.active]) },
    ]);
  });
  $effect(() => {
    list?.querySelector(`[data-index="${eventSearch.active}"]`)?.scrollIntoView({ block: "nearest" });
  });

  async function open(e: CalendarEvent | undefined) {
    if (!e) return;
    eventSearch.active = eventSearch.results.indexOf(e);
    await eventSearch.goTo(e);
    onselect(e);
  }
  function keys(ev: KeyboardEvent) {
    if (ev.isComposing) return;
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
      ev.preventDefault();
      eventSearch.move(ev.key === "ArrowDown" ? 1 : -1);
    } else if (ev.key === "Enter" && !ev.ctrlKey) {
      ev.preventDefault();
      void open(eventSearch.results[eventSearch.active]);
    }
  }

  function when(e: CalendarEvent) {
    const { start } = eventTimes(e);
    const date = start.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short", year: start.getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
    if (e.eventType === "seriesMaster") return `Since ${date}`;
    return e.isAllDay ? date : `${date}, ${start.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`;
  }
</script>

<div data-testid="event-search" data-looking={eventSearch.looking} class="flex min-h-0 flex-1 flex-col">
  <label class="mx-4 mt-3 flex items-center gap-2 rounded-md border border-ink-700 px-3 py-1.5 focus-within:border-accent">
    <Search size={15} class="shrink-0 text-ink-500" />
    <input
      data-testid="event-search-input"
      bind:this={input}
      value={eventSearch.query}
      oninput={(ev) => eventSearch.set(ev.currentTarget.value)}
      onkeydown={keys}
      placeholder="Name, place or person"
      aria-label="Search events"
      aria-describedby={eventSearch.results.length ? `event-result-${eventSearch.active}` : undefined}
      autocomplete="off"
      class="min-w-0 flex-1 bg-transparent text-sm text-ink-100 outline-none placeholder:text-ink-500"
    />
    {#if eventSearch.looking}<LoaderCircle size={15} class="shrink-0 animate-spin text-ink-500" />{/if}
  </label>
  {#if eventSearch.failed.length}
    <p data-testid="event-search-failed" class="px-4 pt-2 text-xs text-warning">Only events on this PC from {names(eventSearch.failed)}: the rest couldn't be searched.</p>
  {/if}

  <div bind:this={list} class="min-h-0 flex-1 overflow-y-auto px-4 py-3">
    {#each eventSearch.groups as g (g.title)}
      <h2 class="mt-2 mb-1 text-xs font-semibold text-ink-500 first:mt-0">{g.title}</h2>
      {#each g.events as e (e.id)}
        {@const i = eventSearch.results.indexOf(e)}
        <button
          data-testid="event-result"
          data-remote-id={e.remoteId}
          data-index={i}
          id="event-result-{i}"
          aria-current={i === eventSearch.active}
          onfocus={() => (eventSearch.active = i)}
          data-active={i === eventSearch.active}
          onclick={() => open(e)}
          class={["grid w-full grid-cols-[13rem_1fr] items-baseline gap-3 rounded-md px-2 py-1.5 text-left text-sm", i === eventSearch.active ? "bg-ink-800" : "hover:bg-ink-800/60"]}
        >
          <span class="truncate text-ink-300">{when(e)}</span>
          <span class="min-w-0 truncate"><CalendarDot {e} /><span class={eventTone(e) === "declined" ? "text-ink-500 line-through" : "text-ink-100"}>{e.subject || "(no title)"}</span>{#if e.seriesMasterId || e.eventType === "seriesMaster"}<Repeat size={12} aria-label="Repeats" class="ml-1.5 inline text-ink-500" />{/if}{#if e.location}<span class="ml-2 text-ink-500">{e.location}</span>{/if}</span>
        </button>
      {/each}
    {/each}
    <p aria-live="polite" class="text-sm text-ink-500">
      {#if eventSearch.enough && !eventSearch.results.length}<span data-testid="event-search-none">{eventSearch.looking ? "Looking further back and ahead…" : "No events found."}</span>{/if}
    </p>
  </div>
</div>
