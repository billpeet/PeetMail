<script lang="ts">
  // The calendar's day or week: an all-day row, overlap columns per day, and a now-line in
  // today's column.
  import { onMount, tick } from "svelte";
  import { addDays, calendar, eventTimes } from "#lib/calendar.svelte.js";
  import { layoutDay } from "#lib/eventLayout.js";
  import { eventTone, TONE_CLASSES } from "#lib/eventTone.js";
  import type { CalendarEvent } from "#lib/api.js";
  import CalendarDot from "./CalendarDot.svelte";
  import JoinChip from "./JoinChip.svelte";

  let { onselect }: { onselect: (e: CalendarEvent) => void } = $props();

  const HOUR = 48;
  let scroller: HTMLDivElement | undefined = $state();
  let now = $state(new Date());

  const first = $derived(calendar.period.from);
  const length = $derived(calendar.span === "day" ? 1 : 7);
  const days = $derived(Array.from({ length }, (_, i) => addDays(first, i)));
  const columns = $derived(`3.5rem repeat(${length}, minmax(0, 1fr))`);
  const todayMs = $derived(calendar.todayStart.getTime());
  // A new day: today's column and the now-line move at once, not on the next minute's tick.
  $effect(() => {
    calendar.todayStart;
    now = new Date();
  });

  const timedByDay = $derived(
    days.map((d) =>
      layoutDay(
        calendar.events.filter((e) => !e.isAllDay).map((e) => ({ ...eventTimes(e), event: e })),
        d,
      ),
    ),
  );

  /** All-day events with the day columns they cover (clipped to what shows). */
  const allDay = $derived(
    calendar.events
      .filter((e) => e.isAllDay)
      .map((e) => {
        const { start, end } = eventTimes(e);
        const from = Math.max(0, Math.round((start.getTime() - first.getTime()) / 86_400_000));
        const to = Math.min(length, Math.round((end.getTime() - first.getTime()) / 86_400_000));
        return { e, from, to };
      })
      .filter((x) => x.to > x.from),
  );

  const time = (d: Date) => d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  const hourLabel = (h: number) => new Date(2000, 0, 1, h).toLocaleTimeString(undefined, { hour: "numeric" });

  const tone = (e: CalendarEvent) => TONE_CLASSES[eventTone(e)];

  onMount(() => {
    tick().then(() => scroller && (scroller.scrollTop = 7 * HOUR));
    // The minute tick checks the date too, so "now" and "today" never disagree past midnight.
    const timer = setInterval(() => {
      now = new Date();
      calendar.rollover(now);
    }, 60_000);
    return () => clearInterval(timer);
  });
</script>

<!-- Day headers + all-day row share the grid's columns. Both reserve the scrollbar's
     width (scrollbar-gutter), so header and body columns line up. -->
<div style:grid-template-columns={columns} class="grid shrink-0 overflow-y-hidden border-b border-ink-800 [scrollbar-gutter:stable]">
  <!-- A single day is named by the title. -->
  {#if length > 1}
  <span></span>
  {#each days as d (d.getTime())}
    {@const today = d.getTime() === todayMs}
    <div data-testid="week-day" data-today={today} class="border-l border-ink-800 px-2 py-2 text-center">
      <span class="block text-xs text-ink-500">{d.toLocaleDateString(undefined, { weekday: "short" })}</span>
      <span class={["mt-0.5 inline-grid size-7 place-items-center rounded-full text-sm", today ? "bg-accent font-semibold text-chrome" : "text-ink-100"]}>{d.getDate()}</span>
    </div>
  {/each}
  {/if}
  {#if allDay.length}
    <span class="py-1 pr-2 text-right text-[11px] text-ink-500">all day</span>
    <div class="relative grid gap-y-1 py-1" style:grid-column="2 / -1" style:grid-template-columns="repeat({length}, minmax(0, 1fr))">
      {#each allDay as { e, from, to } (e.id)}
        <button
          data-testid="week-all-day"
          data-remote-id={e.remoteId}
          data-tone={eventTone(e)}
          onclick={() => onselect(e)}
          style:grid-column="{from + 1} / {to + 1}"
          class="mx-0.5 truncate rounded px-2 py-0.5 text-left text-xs {tone(e)}"><CalendarDot {e} />{e.subject}</button
        >
      {/each}
    </div>
  {/if}
</div>

<div bind:this={scroller} class="min-h-0 flex-1 overflow-y-auto [scrollbar-gutter:stable]">
  <div class="relative grid" style:grid-template-columns={columns} style:height="{24 * HOUR}px">
    <div class="relative">
      {#each Array.from({ length: 24 }, (_, h) => h) as h (h)}
        <span class="absolute right-2 -translate-y-2 text-[11px] text-ink-500" style:top="{h * HOUR}px">{h === 0 ? "" : hourLabel(h)}</span>
      {/each}
    </div>
    {#each days as d, di (d.getTime())}
      <div data-testid="week-column" class="relative border-l border-ink-800">
        {#each Array.from({ length: 24 }, (_, h) => h) as h (h)}
          <div class="absolute inset-x-0 border-t border-ink-800" style:top="{h * HOUR}px"></div>
        {/each}
        {#each timedByDay[di] as p (p.item.event.id)}
          {@const e = p.item.event}
          {@const px = (p.height / 60) * HOUR - 2}
          <button
            data-testid="week-event"
            data-remote-id={e.remoteId}
            data-response={e.response ?? "none"}
            data-tone={eventTone(e)}
            onclick={() => onselect(e)}
            title="{e.subject}{e.location ? ` · ${e.location}` : ''}"
            class={[
              "absolute overflow-hidden rounded-md px-1.5 text-left leading-tight",
              // Short events get one compact line instead of a clipped two-line block.
              px < 22 ? "flex items-center text-[10px]" : "py-0.5 text-[11px]",
              tone(e),
            ]}
            style:top="{(p.top / 60) * HOUR + 1}px"
            style:height="{px}px"
            style:left="calc({(p.col / p.cols) * 100}% + 2px)"
            style:width="calc({100 / p.cols}% - 4px)"
          >
            <JoinChip {e} {now} testid="week-join" compact={px < 16} />
            <span class="block truncate font-semibold"><CalendarDot {e} />{e.subject || "(no title)"}</span>
            {#if px >= 32}<span class="block truncate text-ink-300">{time(p.item.start)}</span>{/if}
          </button>
        {/each}
        {#if d.getTime() === todayMs}
          <div data-testid="week-now-line" class="pointer-events-none absolute inset-x-0 z-10 border-t-2 border-danger" style:top="{((now.getTime() - todayMs) / 3_600_000) * HOUR}px"></div>
        {/if}
      </div>
    {/each}
  </div>
</div>
