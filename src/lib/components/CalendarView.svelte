<script lang="ts">
  // Full calendar (g c): a day, a week (starting on the day set in Settings) or a month, or what a
  // search found. D, W and M switch, ←/→ go to the next, t to today, / searches, Esc goes back.
  import { onMount } from "svelte";
  import { ArrowLeft, ChevronLeft, ChevronRight, ListChecks, Plus, Search } from "@lucide/svelte";
  import { addDays, calendar, type Span } from "#lib/calendar.svelte.js";
  import { eventSearch } from "#lib/eventSearch.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import BeyondNotice from "./BeyondNotice.svelte";
  import EventSearch from "./EventSearch.svelte";
  import HoursView from "./HoursView.svelte";
  import MonthView from "./MonthView.svelte";
  import type { CalendarEvent } from "#lib/api.js";

  const SPANS: [Span, string, string][] = [["day", "Day", "D"], ["week", "Week", "W"], ["month", "Month", "M"]];

  const title = $derived.by(() => {
    const { start: first, end } = calendar.period;
    if (calendar.span === "day") return first.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric" });
    const last = addDays(end, -1);
    return first.getMonth() === last.getMonth()
      ? `${first.toLocaleDateString(undefined, { month: "long" })} ${first.getFullYear()}`
      : `${first.toLocaleDateString(undefined, { month: "short" })} – ${last.toLocaleDateString(undefined, { month: "short", year: "numeric" })}`;
  });

  function select(e: CalendarEvent) {
    calendar.selected = e;
    mail.overlay = "event";
  }

  onMount(() => {
    calendar.loadPeriod();
    return () => eventSearch.end();
  });
</script>

<div data-testid="week-view" data-span={calendar.span} class="flex h-full min-w-0 flex-1 flex-col">
  <header class="flex h-14 shrink-0 items-center gap-2 border-b border-ink-800 px-4">
    <button data-testid="week-back" title="Back to inbox (Esc)" aria-label="Back to inbox" onclick={() => mail.back()} class="icon-btn"><ArrowLeft size={17} /></button>
    {#if eventSearch.open}
      <h1 class="ml-1 text-[17px] font-semibold text-ink-100">Search events</h1>
    {:else}
      <h1 data-testid="week-title" class="ml-1 min-w-0 truncate text-[17px] font-semibold text-ink-100">{title}</h1>
      <span class="ml-auto flex items-center gap-1">
        <span role="group" aria-label="Show" class="mr-2 flex rounded-md border border-ink-800 p-0.5">
          {#each SPANS as [span, name, key] (span)}
            <button data-testid="calendar-span" data-span={span} title="{name} ({key})" aria-pressed={calendar.span === span} onclick={() => calendar.setSpan(span)} class={["rounded px-2.5 py-0.5 text-sm", calendar.span === span ? "bg-ink-800 text-ink-100" : "text-ink-500 hover:text-ink-100"]}>{name}</button>
          {/each}
        </span>
        <button data-testid="calendar-search" title="Search events (/)" aria-label="Search events" onclick={() => eventSearch.start()} class="icon-btn"><Search size={16} /></button>
        {#if mail.ownAccounts.some((a) => a.provider === "google")}
          <button data-testid="calendar-calendars" title="Choose calendars" aria-label="Choose calendars" onclick={() => mail.openSettings("calendar")} class="icon-btn"><ListChecks size={17} /></button>
        {/if}
        <button data-testid="week-new" title="New event (Shift+C)" aria-label="New event" onclick={() => (mail.overlay = "quickadd")} class="icon-btn"><Plus size={17} /></button>
        <button data-testid="week-prev" title="Previous {calendar.span} (←)" aria-label="Previous {calendar.span}" onclick={() => calendar.shift(-1)} class="icon-btn"><ChevronLeft size={17} /></button>
        <button data-testid="week-today" title="Today (T)" onclick={() => calendar.goToNow()} disabled={calendar.isNow} class="rounded-md px-2.5 py-1 text-sm text-ink-300 hover:bg-ink-800 hover:text-ink-100 disabled:opacity-40">Today</button>
        <button data-testid="week-next" title="Next {calendar.span} (→)" aria-label="Next {calendar.span}" onclick={() => calendar.shift(1)} class="icon-btn"><ChevronRight size={17} /></button>
      </span>
    {/if}
  </header>
  {#if eventSearch.open}
    <EventSearch onselect={select} />
  {:else}
    <BeyondNotice beyond={calendar.beyond} onretry={() => calendar.loadPeriod()} />
    {#if calendar.span === "month"}<MonthView onselect={select} />{:else}<HoursView onselect={select} />{/if}
  {/if}
</div>
