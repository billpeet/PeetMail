<script lang="ts">
  import { FileText, Pencil, Reply, SmilePlus, Trash2 } from "@lucide/svelte";
  import { api } from "#lib/api.js";
  import { chat } from "#lib/chat.svelte.js";
  import { REACTIONS, tone, type AccountId, type ChatMessage } from "#lib/chat.js";
  import { pictures } from "#lib/chatPictures.js";
  import { longDate } from "#lib/format.js";
  import { openLinksExternally } from "#lib/markdown.js";
  import Avatar from "./Avatar.svelte";

  let { m, accountId, first, group, onquote, onjump }: { m: ChatMessage; accountId: AccountId; first: boolean; group: boolean; onquote: () => void; onjump: (id: string) => void } = $props();

  const selected = $derived(chat.messageId === m.id);
  const time = $derived(new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" }).format(new Date(m.createdAt)));

  // Every refresh replaces the message with an equal one. Going by the text itself leaves the
  // body alone then; writing it again would throw its pictures away and load new ones. The
  // account is read through the chat, which is replaced as well.
  const html = $derived(m.html);
  const account = $derived(accountId);

  function load(img: HTMLImageElement, url: string) {
    // Drawn with the rest of the message, not a frame later.
    img.decoding = "sync";
    const have = pictures.now(account, url);
    if (have) img.src = have;
    else
      pictures.load(account, url).then(
        (data) => (img.src = data),
        () => {
          img.alt = "This picture couldn't be loaded";
          img.dataset.failed = "";
        },
      );
  }

  const MAX_HEIGHT = 320;
  /** Takes the room the picture will need, when the service says how big it is. */
  function reserve(img: HTMLImageElement) {
    const [w, h] = ["width", "height"].map((a) => Number(img.getAttribute(a)));
    // The box below replaces them: together with a height limit they'd stretch it.
    img.removeAttribute("width");
    img.removeAttribute("height");
    if (!w || !h) return;
    img.style.width = `${Math.min(w, (MAX_HEIGHT * w) / h)}px`;
    img.style.aspectRatio = `auto ${w} / ${h}`;
  }

  /** Rust leaves pictures without a src: the service's own are fetched now, others when asked. */
  function fill(html: string) {
    return (body: HTMLElement) => {
      body.innerHTML = html;
      body.querySelectorAll("img").forEach(reserve);
      for (const img of body.querySelectorAll<HTMLImageElement>("img[data-hosted]")) load(img, img.dataset.hosted!);
      for (const img of body.querySelectorAll<HTMLImageElement>("img[data-remote]")) {
        const button = document.createElement("button");
        button.dataset.testid = "chat-load-picture";
        button.textContent = "Load picture from the web";
        button.onclick = () => {
          button.replaceWith(img);
          load(img, img.dataset.remote!);
        };
        img.replaceWith(button);
      }
    };
  }
</script>

{#if m.event}
  <p data-testid="chat-event" class="py-2 text-center text-xs text-ink-500">{m.event}</p>
{:else}
  <div
    data-testid="chat-message"
    data-message-id={m.id}
    data-mine={m.mine}
    data-selected={selected}
    data-state={m.pending?.state ?? "sent"}
    class={["group relative flex flex-col px-5", first ? "pt-3" : "pt-1", m.mine ? "items-end" : "items-start", !m.mine && group && "pl-14"]}
  >
    {#if first && !m.mine && group}<span class="absolute top-3.5 left-4"><Avatar id={m.fromId} name={m.fromName} size={30} /></span>{/if}
    {#if first}
      <span class="mb-1 flex items-baseline gap-2 text-xs text-ink-500">
        {#if !m.mine}<span style:color={tone(m.fromId ?? m.fromName)} class="font-semibold">{m.fromName}</span>{/if}
        <time datetime={m.createdAt} title={longDate(m.createdAt)}>{time}</time>
      </span>
    {/if}
    <div class={["flex max-w-[75%] items-center gap-1", m.mine && "flex-row-reverse"]}>
      <div
        title={longDate(m.createdAt)}
        class={[
          "min-w-0 rounded-xl px-3 py-2",
          m.mine ? "bg-mine" : "bg-ink-900",
          selected && "ring-1 ring-accent",
          m.pending?.state === "sending" && "opacity-60",
        ]}
      >
        {#each m.deleted ? [] : m.quotes as q (q.messageId)}
          <button data-testid="chat-quote" onclick={() => onjump(q.messageId)} class="-mx-1 mb-1.5 block w-[calc(100%+0.5rem)] rounded-md bg-ink-950/50 px-2 py-1.5 text-left text-xs text-ink-300 hover:text-ink-100">
            <span class="font-semibold">{q.from}</span>
            <span class="line-clamp-2">{q.preview}</span>
          </button>
        {/each}
        {#if m.deleted}
          <p class="text-sm text-ink-300 italic">Message deleted</p>
        {:else if m.pending}
          <p class="text-sm leading-relaxed break-words whitespace-pre-wrap text-ink-100 select-text">{m.pending.out.text}</p>
          {#each m.pending.out.images as img}<img src="data:{img.contentType};base64,{img.data}" alt="" class="my-1 max-h-80 max-w-full rounded" />{/each}
        {:else if html}
          <!-- Links open in the browser; they're focusable themselves, so Enter works too. -->
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
          <div data-testid="chat-body" class="chat-body" onclick={openLinksExternally} {@attach fill(html)}></div>
        {/if}
        {#each m.deleted ? [] : m.attachments as a, n}
          <button
            data-testid="chat-attachment"
            disabled={!a.url && !a.kept}
            onclick={() => (a.kept ? chat.openFile(m, n) : a.url && api.openExternal(a.url))}
            title={a.kept ? "Open" : a.url ? "Open in the browser" : undefined}
            class="mt-1.5 flex max-w-full items-center gap-2 rounded-md border border-ink-700 px-2 py-1.5 text-xs text-ink-300 enabled:hover:text-ink-100"
          >
            <FileText size={14} class="shrink-0" /><span class="truncate">{a.name}</span>{#if chat.fetching === m.id}<span class="shrink-0 text-ink-500">Opening…</span>{/if}
          </button>
        {/each}
        {#if m.edited && !m.deleted}<span data-testid="chat-edited" class="text-xs text-ink-300">Edited</span>{/if}
      </div>

      {#if !m.pending && !m.deleted}
        <div class={["flex shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100", (selected || chat.reactingTo === m.id) && "opacity-100"]}>
          <button data-testid="chat-react" title="React (+)" aria-label="React" onclick={() => (chat.reactingTo = chat.reactingTo === m.id ? null : m.id)} class="icon-btn size-7"><SmilePlus size={15} /></button>
          <button data-testid="chat-reply" title="Reply with a quote (Q)" aria-label="Reply with a quote" onclick={onquote} class="icon-btn size-7"><Reply size={15} /></button>
          {#if m.mine}
            <button data-testid="chat-edit" title="Edit (E)" aria-label="Edit" onclick={() => chat.startEdit(m)} class="icon-btn size-7"><Pencil size={14} /></button>
            <button data-testid="chat-delete" title="Delete (#)" aria-label="Delete" onclick={() => chat.remove(m)} class="icon-btn size-7"><Trash2 size={14} /></button>
          {/if}
        </div>
      {/if}
    </div>

    {#if chat.reactingTo === m.id}
      <div data-testid="chat-reactions-picker" class="mt-1 flex gap-1 rounded-lg border border-ink-700 bg-ink-900 p-1 shadow-xl">
        {#each REACTIONS as emoji, i}
          <button data-testid="chat-reaction-choice" onclick={() => chat.react(m, emoji)} title={String(i + 1)} class="flex flex-col items-center rounded px-2 py-1 text-lg hover:bg-ink-800">{emoji}<span class="text-[10px] text-ink-500">{i + 1}</span></button>
        {/each}
      </div>
    {/if}
    {#if m.reactions.length && !m.deleted}
      <div class="mt-1 flex flex-wrap gap-1">
        {#each m.reactions as r (r.emoji)}
          <button
            data-testid="chat-reaction"
            data-mine={r.mine}
            title={r.names.join(", ")}
            onclick={() => chat.react(m, r.emoji)}
            class={["rounded-full border px-2 py-0.5 text-xs", r.mine ? "border-accent bg-mine text-ink-100" : "border-ink-700 text-ink-300 hover:text-ink-100"]}>{r.emoji} {r.count}</button
          >
        {/each}
      </div>
    {/if}
    {#if m.pending?.state === "sending"}
      <span class="mt-0.5 text-xs text-ink-500">Sending…</span>
    {:else if m.pending}
      <span class="mt-0.5 flex max-w-[75%] flex-wrap justify-end gap-x-3 text-xs text-danger">
        <span data-testid="chat-send-error">Not sent. {m.pending.error ?? ""}</span>
        <button data-testid="chat-retry" onclick={() => chat.retry(m.id)} class="text-ink-300 hover:text-ink-100">Try again</button>
        <button data-testid="chat-discard" onclick={() => chat.discard(m.id)} class="text-ink-300 hover:text-ink-100">Discard</button>
      </span>
    {/if}
  </div>
{/if}
