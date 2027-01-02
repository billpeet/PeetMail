<script lang="ts">
  // Under the guests in the event editor: the day of the meeting with when you, the guests and
  // the room are busy, who can't make the time chosen, and the next times everyone can. A click
  // in the day, or Ctrl+Shift+F, moves the meeting.
  import { onMount, untrack } from "svelte";
  import { api, onCalendarChanged, type EditAttendee } from "#lib/api.js";
  import { searchEnd, type Editing, type FreeBusy } from "#lib/availability.svelte.js";
  import { addDays, startOfDay } from "#lib/calendar.svelte.js";
  import { senderName } from "#lib/format.js";
  import { busyAt, hoursShown, names, nextFree, withoutMeeting, type Busy } from "#lib/freeTimes.js";
  import { keymap } from "#lib/keys.svelte.js";
  import { layout } from "#lib/layout.svelte.js";
  import { mail } from "#lib/mail.svelte.js";
  import { refusal } from "#lib/people.svelte.js";

  let { found, accountId, guests, start, end, repeats = false, editing = null, was = null, onpick }: {
    /** What's known so far. The editor's: it outlasts a date that's half typed. */
    found: FreeBusy;
    accountId: number;
    guests: EditAttendee[];
    start: Date;
    end: Date;
    /** It's only looked at the first time it happens. */
    repeats?: boolean;
    editing?: Editing | null;
    /** The meeting as it's saved: in its guests' calendars already. */
    was?: { start: Date; end: Date; guests: string[] } | null;
    onpick: (start: Date) => void;
  } = $props();

  const NOT_NOW = "peetmail.freeBusyNotNow";
  const read = (): number[] => {
    try {
      return JSON.parse(localStorage.getItem(NOT_NOW) ?? "[]");
    } catch {
      return [];
    }
  };
  let notNow = $state(read());

  // By value: an answer coming in, or the end moving, is no reason to ask.
  const who = $derived(guests.map((g) => g.address).join("\n"));
  const day = $derived(startOfDay(start).getTime());
  /** Asked again after the permission was given. */
  let again = $state(0);
  $effect(() => {
    void again;
    const args = [accountId, who.split("\n"), new Date(day)] as const;
    untrack(() => found.want(...args, editing));
  });

  const [from, to] = $derived([start.getTime(), end.getTime()]);
  const loading = $derived(found.loading || found.ownLoading);
  type Row = { key: string; name: string; busy: Busy[]; state: "known" | "unknown" | "waiting"; optional: boolean; clash: Busy | null };
  /** Every time the meeting is in a guest's calendar: as saved, and the rest of a series. */
  const its = $derived(was ? [{ start: was.start.getTime(), end: was.end.getTime() }, ...found.its.filter((t) => t.start !== was.start.getTime())] : []);
  const rows = $derived.by((): Row[] => [
    { key: "", name: "You", busy: found.own, state: found.ownLoading ? "waiting" : found.ownMissing.length ? "unknown" : "known", optional: false, clash: busyAt(found.own, from, to) },
    ...guests.map((g): Row => {
      const key = g.address.toLowerCase();
      const theirs = found.people.get(key);
      const has = !!was && was.guests.includes(key);
      const busy = theirs ? (has ? its : []).reduce((left, t) => withoutMeeting(left, t.start, t.end, theirs.joined), theirs.busy) : [];
      return {
        key,
        name: senderName(g.name, g.address),
        busy,
        clash: busyAt(busy, from, to),
        state: theirs ? "known" : theirs === null || !found.loading ? "unknown" : "waiting",
        optional: g.optional,
      };
    }),
  ]);
  const cant = $derived(rows.filter((r) => r.clash));
  const unknown = $derived(rows.filter((r) => r.key && r.state === "unknown"));
  /** Somebody besides you can be seen. */
  const seen = $derived(rows.some((r) => r.key && r.state === "known"));
  const then = $derived(repeats ? "the first time" : "then");

  const until = $derived(searchEnd(new Date(day)));
  /** Another time can be suggested: not for a whole series, nor while an answer is missing. */
  const suggests = $derived(seen && !loading && !found.error && !editing?.series && !!found.until && found.until >= until);
  // Whoever is optional doesn't hold it up.
  const needed = $derived(rows.filter((r) => !r.optional));
  const free = $derived(suggests ? nextFree(needed.map((r) => r.busy), Math.max(from, Date.now()), to - from, until.getTime(), 3) : []);
  /** They have to be there, and may be busy at the times suggested. */
  const notCounted = $derived(needed.filter((r) => r.state === "unknown").map((r) => (r.key ? r.name : "all of your own calendar")));

  // ----- the day -----
  const hours = $derived(hoursShown(start, end));
  const open = $derived(new Date(start.getFullYear(), start.getMonth(), start.getDate(), hours.from).getTime());
  const close = $derived(new Date(start.getFullYear(), start.getMonth(), start.getDate(), hours.to).getTime());
  const at = (t: number) => ((Math.min(Math.max(t, open), close) - open) / (close - open)) * 100;
  // Where each hour really is: a day the clocks change is an hour shorter or longer.
  const ticks = $derived(Array.from({ length: hours.to - hours.from }, (_, i) => new Date(start.getFullYear(), start.getMonth(), start.getDate(), hours.from + i).getTime()));
  const place = (s: number, e: number) => `left:${at(s)}%;width:${at(e) - at(s)}%`;
  const BLOCK = { busy: "bg-ink-500", tentative: "border border-dashed border-ink-500 bg-ink-700", oof: "bg-warning/60" };
  const SAYS = { busy: "Busy", tentative: "Maybe busy", oof: "Away" };

  const time = (t: number) => new Date(t).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  function when(t: number) {
    const d = new Date(t);
    if (startOfDay(d).getTime() === day) return time(t);
    const near = d < addDays(new Date(day), 7);
    return `${d.toLocaleDateString(undefined, near ? { weekday: "short" } : { weekday: "short", day: "numeric", month: "short" })} ${time(t)}`;
  }

  const inDay = (r: Row) => r.busy.filter((x) => x.end > open && x.start < close);
  const says = (x: Busy) => `${SAYS[x.status]} ${time(x.start)} – ${time(x.end)}`;

  /** The quarter of an hour clicked is where it starts. */
  function pick(e: MouseEvent) {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const quarter = 15 * 60_000;
    onpick(new Date(open + Math.floor((((e.clientX - box.left) / box.width) * (close - open)) / quarter) * quarter));
  }

  // ----- Google asks for a permission of its own -----
  let asking = $state(false);
  let refused = $state<string | null>(null);
  async function allow() {
    if (!found.needs) return;
    asking = true;
    refused = null;
    try {
      await api.reconnectAccount(accountId, [found.needs]);
      found.reset();
      again++;
    } catch (e) {
      refused = refusal(e);
    } finally {
      asking = false;
    }
  }
  function setNotNow(list: number[]) {
    notNow = list;
    localStorage.setItem(NOT_NOW, JSON.stringify(list));
  }
  function retry() {
    found.startOver();
    again++;
  }

  onMount(() => {
    const changed = onCalendarChanged(() => void found.refreshOwn());
    const keys = keymap.register([
      { id: "editor.nextFree", keys: "ctrl+shift+f", label: "Move to the next time everyone's free", group: "Event editor", when: () => mail.overlay === "editevent" && free.length > 0, run: () => onpick(new Date(free[0])) },
    ]);
    return () => {
      keys();
      void changed.then((stop) => stop());
    };
  });
</script>

<div data-testid="guest-times" data-loading={loading} class="min-w-0 space-y-2">
  <p data-testid="guest-times-summary" aria-live="polite" class="text-sm">
    {#if loading}
      <span class="text-ink-500">Looking at calendars…</span>
    {:else if cant.length}
      <span class="text-warning">{names(cant.map((r) => r.name))} {cant.length > 1 || cant[0].key === "" ? "aren't" : "isn't"} free {then}</span>
    {:else if seen}
      <span class="text-success">{unknown.length || found.ownMissing.length ? "Everyone PeetMail can see is free" : "Everyone's free"} {then}</span>
    {:else if found.ownMissing.length}
      <span class="text-ink-300">PeetMail can't tell who's free {then}</span>
    {:else}
      <span class="text-ink-300">You're free {then}</span>
    {/if}
  </p>

  <!-- A phone has no room for the day: it says who's free, and when next. -->
  <div class={["grid max-h-52 items-center gap-x-2 gap-y-1 overflow-y-auto text-xs", layout.compact ? "grid-cols-[1fr_auto]" : "grid-cols-[8rem_1fr_5.5rem]"]}>
    {#if !layout.compact}
    <span></span>
    <div class="relative h-4 text-[10px] text-ink-500" aria-hidden="true">
      {#each ticks as t, i (i)}
        {#if i % 2 === 0}<span class="absolute" style="left:{at(t)}%">{new Date(t).toLocaleTimeString(undefined, { hour: "numeric" })}</span>{/if}
      {/each}
    </div>
    <span></span>
    {/if}
    {#each rows as r (r.key)}
      <span class="relative truncate text-ink-300" title={r.key || undefined}>{r.name}{#if r.optional}<span class="text-ink-500">{" "}(optional)</span>{/if}<span data-testid="guest-times-spoken" data-address={r.key} class="sr-only">{" "}{inDay(r).map(says).join(", ")}</span></span>
      {#if !layout.compact}<div data-testid="guest-times-day" data-address={r.key} role="presentation" onclick={pick} class={["relative h-5 cursor-pointer overflow-hidden rounded-sm bg-ink-950", r.state === "unknown" && "opacity-40"]}>
        {#each ticks as t, i (i)}{#if i}<span class="absolute inset-y-0 w-px bg-ink-800" style="left:{at(t)}%"></span>{/if}{/each}
        {#each inDay(r) as x, i (i)}
          <span data-testid="guest-times-busy" data-status={x.status} title={says(x)} class={["absolute inset-y-0.5 rounded-sm", BLOCK[x.status]]} style={place(x.start, x.end)}></span>
        {/each}
        <span class={["pointer-events-none absolute inset-y-0 border-x-2", r.clash ? "border-danger bg-danger/25" : "border-accent bg-accent/25"]} style={place(from, to)}></span>
      </div>{/if}
      <span data-testid="guest-times-state" data-address={r.key} class={r.clash ? "text-warning" : "text-ink-500"}>{r.clash ? SAYS[r.clash.status] : r.state === "waiting" ? "…" : r.state === "unknown" ? "Can't tell" : "Free"}</span>
    {/each}
  </div>

  {#if found.needs && !notNow.includes(accountId)}
    <div data-testid="guest-times-permission" class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
      <span class="text-ink-300">To see when your guests are free, PeetMail needs permission to see availability in Google Calendar.</span>
      {#if asking}
        <span class="text-ink-300">Finish in your browser…</span>
        <button type="button" data-testid="guest-times-cancel" onclick={() => api.cancelSignIn()} class="text-ink-500 hover:text-ink-100">Cancel</button>
      {:else}
        <button type="button" data-testid="guest-times-allow" onclick={allow} class="rounded-md bg-accent px-2.5 py-1 font-medium text-chrome hover:brightness-110">Allow</button>
        <button type="button" data-testid="guest-times-not-now" onclick={() => setNotNow([...notNow, accountId])} class="text-ink-500 hover:text-ink-100">Not now</button>
      {/if}
      {#if refused}<span data-testid="guest-times-refused" class="text-danger">{refused}</span>{/if}
    </div>
  {:else if found.needs}
    <button type="button" data-testid="guest-times-ask" onclick={() => setNotNow(notNow.filter((id) => id !== accountId))} class="text-xs text-accent hover:underline">See when your guests are free</button>
  {:else if found.unsupported}
    <p data-testid="guest-times-note" class="text-xs text-ink-500">A personal Outlook account can't see when others are free.</p>
  {:else if found.error}
    <p data-testid="guest-times-note" class="text-xs text-danger">PeetMail couldn't ask for your guests' calendars. <button type="button" data-testid="guest-times-retry" onclick={retry} class="text-accent hover:underline">Try again</button></p>
  {:else if unknown.length}
    <p data-testid="guest-times-note" class="text-xs text-ink-500">PeetMail can't see the calendar of {names(unknown.map((r) => r.name))}. People outside your organisation usually don't share theirs.</p>
  {/if}

  {#if found.ownMissing.length}
    <p data-testid="guest-times-own-note" class="text-xs text-danger">PeetMail couldn't get your own calendar for these days from {names(found.ownMissing)}. <button type="button" data-testid="guest-times-own-retry" onclick={retry} class="text-accent hover:underline">Try again</button></p>
  {/if}

  {#if suggests}
    <div class="flex flex-wrap items-center gap-1.5 text-xs">
      {#if free.length}
        <span data-testid="guest-times-next" class="text-ink-500">Next free{notCounted.length ? `, not counting ${names(notCounted)}` : ""}:</span>
        {#each free as t, i (t)}
          <button type="button" data-testid="guest-times-free" data-start={new Date(t).toISOString()} title={i ? undefined : "Ctrl+Shift+F"} onclick={() => onpick(new Date(t))} class="rounded-md border border-ink-700 px-2 py-0.5 text-ink-100 hover:border-accent">{when(t)}</button>
        {/each}
        {#if !layout.compact}<kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>F</kbd>{/if}
      {:else}
        <span data-testid="guest-times-none" class="text-ink-500">No time in the next two weeks suits everyone (weekdays, 9 to 5).</span>
      {/if}
    </div>
  {/if}
</div>
