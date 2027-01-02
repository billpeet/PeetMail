<script lang="ts">
  // Whose calendar an event is in, as a dot of its colour. Only when there's more than one.
  import type { CalendarEvent } from "#lib/api.js";
  import { calendars } from "#lib/calendars.svelte.js";
  import { mail } from "#lib/mail.svelte.js";

  let { e }: { e: CalendarEvent } = $props();
  const name = $derived([e.calendarId ? e.calendarName : null, mail.accountOf(e.accountId)?.email].filter(Boolean).join(" · "));
</script>

{#if calendars.several}<span data-testid="event-account" data-calendar={e.calendarId} title={name} style:background-color={e.calendarId ? e.calendarColor : null} class={["mr-1 inline-block size-2 shrink-0 rounded-full align-middle", mail.accountColor(e.accountId)]}></span>{/if}
