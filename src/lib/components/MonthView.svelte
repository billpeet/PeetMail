<script lang="ts">
  // The calendar's month: whole weeks, with what's on each day. Events over several days are bars
  // across them. What doesn't fit is "+2 more", which opens the day, as does the day's number.
  import { addDays, calendar, eventTimes } from "#lib/calendar.svelte.js";
  import { eventTone, TONE_CLASSES } from "#lib/eventTone.js";
  import { fitWeek, layoutMonth } from "#lib/monthLayout.js";
  import type { CalendarEvent } from "#lib/api.js";
  import CalendarDot from "./CalendarDot.svelte";

  let { onselect }: { onselect: (e: CalendarEvent) => void } = $props();

  const ROW = 22; // px per event
  const HEAD = 30; // px for the days' numbers
  let height = $state(0);

  const weeks = $derived(Math.round((calendar.period.to.getTime() - calendar.period.from.getTime()) / (7 * 86_400_000)));
  const placed = $derived(layoutMonth(calendar.events.map((e) => ({ ...eventTimes(e), allDay: e.isAllDay, event: e })), calendar.period.from, weeks));
  const rows = $derived(Math.max(1, Math.floor((height / weeks - HEAD - 2) / ROW)));
  const shown = $derived(placed.map((w) => fitWeek(w, rows)));
  const dayOf = (w: number, d: number) => addDays(calendar.period.from, w * 7 + d);
  const time = (e: CalendarEvent) => eventTimes(e).start.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const long = (d: Date) => d.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" });
  const openDay = (d: Date) => void calendar.show(d, "day");
</script>

<div data-testid="month-view" class="flex min-h-0 flex-1 flex-col">
  <div class="grid shrink-0 grid-cols-7 border-b border-ink-800" aria-hidden="true">
    {#each Array.from({ length: 7 }, (_, d) => dayOf(0, d)) as d (d.getTime())}
      <span class="py-1.5 text-center text-xs text-ink-500">{d.toLocaleDateString(undefined, { weekday: "short" })}</span>
    {/each}
  </div>
  <div bind:clientHeight={height} class="grid min-h-0 flex-1" style:grid-template-rows="repeat({weeks}, minmax(0, 1fr))">
    {#each shown as week, w (w)}
      <div data-testid="month-week" class="relative min-h-0 overflow-hidden border-b border-ink-800">
        <div class="absolute inset-0 grid grid-cols-7">
          {#each Array.from({ length: 7 }, (_, d) => dayOf(w, d)) as d (d.getTime())}
            {@const today = d.getTime() === calendar.todayStart.getTime()}
            {@const other = d < calendar.period.start || d >= calendar.period.end}
            <div data-testid="month-day" data-today={today} data-other={other} class={["min-w-0 border-l border-ink-800 p-1 text-center first:border-l-0", other && "bg-ink-950/40"]}>
              <button data-testid="month-day-number" aria-label={long(d)} onclick={() => openDay(d)} class={["inline-grid size-6 place-items-center rounded-full text-xs", today ? "bg-accent font-semibold text-chrome" : other ? "text-ink-500 hover:bg-ink-800" : "text-ink-100 hover:bg-ink-800"]}>{d.getDate()}</button>
            </div>
          {/each}
        </div>
        <div class="pointer-events-none absolute inset-x-0 bottom-0 grid grid-cols-7" style:top="{HEAD}px" style:grid-auto-rows="{ROW}px">
          {#each week.shown as p (p.event.id)}
            {@const e = p.event}
            <button
              data-testid="month-event"
              data-remote-id={e.remoteId}
              data-tone={eventTone(e)}
              data-span={p.span}
              onclick={() => onselect(e)}
              title="{e.subject}{e.location ? ` · ${e.location}` : ''}"
              style:grid-column="{p.col + 1} / span {p.span}"
              style:grid-row={p.lane + 1}
              class={[
                "pointer-events-auto h-5 min-w-0 truncate px-1.5 text-left text-[11px] leading-[18px]",
                p.bar ? TONE_CLASSES[eventTone(e)] : ["rounded hover:bg-ink-800", eventTone(e) === "declined" ? "text-ink-500 line-through" : "text-ink-100"],
                p.before ? "rounded-l-none" : "ml-1 rounded-l",
                p.after ? "rounded-r-none" : "mr-1 rounded-r",
              ]}><CalendarDot {e} />{#if !p.bar}<span class="mr-1 text-ink-500">{time(e)}</span>{/if}{e.subject || "(no title)"}</button
            >
          {/each}
          {#each week.more as n, d (d)}
            {#if n}
              <button data-testid="month-more" aria-label="{n} more on {long(dayOf(w, d))}" onclick={() => openDay(dayOf(w, d))} style:grid-column={d + 1} style:grid-row={rows} class="pointer-events-auto mx-1 h-5 truncate rounded px-1.5 text-left text-[11px] text-ink-500 hover:bg-ink-800 hover:text-ink-100">+{n} more</button>
            {/if}
          {/each}
        </div>
      </div>
    {/each}
  </div>
</div>
