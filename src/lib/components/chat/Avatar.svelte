<script lang="ts">
  import { Video } from "@lucide/svelte";
  import { initials, tone, type Chat } from "#lib/chat.js";

  /** A person, or a chat: its other person, the first two of a group, or a meeting. */
  let { id, name, chat, size = 36 }: { id?: string | null; name?: string; chat?: Chat; size?: number } = $props();

  const people = $derived(chat ? chat.members.map((m) => ({ key: m.id ?? m.name, name: m.name })) : [{ key: id ?? name ?? "", name: name ?? "" }]);
  const pair = $derived(chat?.kind !== "oneOnOne" && chat?.kind !== "meeting" && people.length > 1);
</script>

{#snippet disc(key: string, label: string, px: number, extra: string)}
  <span style:background={tone(key)} style:width="{px}px" style:height="{px}px" style:font-size="{Math.round(px * 0.38)}px" class={["grid shrink-0 place-items-center rounded-full font-semibold text-chrome", extra]}>{label}</span>
{/snippet}

<span aria-hidden="true" data-testid="chat-avatar" class="relative block shrink-0" style:width="{size}px" style:height="{size}px">
  {#if chat?.kind === "meeting"}
    <span style:background={tone(chat.id)} class="grid size-full place-items-center rounded-[30%] text-chrome"><Video size={Math.round(size * 0.5)} /></span>
  {:else if pair}
    {@render disc(people[0].key, initials(people[0].name), Math.round(size * 0.62), "absolute top-0 left-0")}
    {@render disc(people[1].key, initials(people[1].name), Math.round(size * 0.62), "absolute right-0 bottom-0 ring-2 ring-ink-950")}
  {:else}
    {@render disc(people[0]?.key ?? chat?.id ?? "", initials(people[0]?.name ?? chat?.title ?? ""), size, "")}
  {/if}
</span>
