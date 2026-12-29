<script lang="ts">
  // Writes to the open chat, or edits one of its messages. Enter sends, Shift+Enter starts a
  // line, Ctrl+Enter sends and puts the chat in Done, @ names someone, pasted pictures go along.
  import { tick, untrack } from "svelte";
  import { ImagePlus, Reply, SendHorizontal, X } from "@lucide/svelte";
  import { chat } from "#lib/chat.svelte.js";
  import { matchPeople, mentionAt, mentionsIn, type Chat, type Person } from "#lib/chat.js";

  let { c, input = $bindable() }: { c: Chat; input?: HTMLTextAreaElement } = $props();

  const MAX_BYTES = 3 * 1024 * 1024; // chat/teams/mod.rs has the same limit
  const editing = $derived(chat.editing);
  const draft = $derived(chat.draft(c.id));
  let editText = $state("");
  const text = $derived(editing ? editText : draft.text);
  const canSend = $derived(!!text.trim() || (!editing && draft.images.length > 0));
  let picker: HTMLInputElement | undefined = $state();

  $effect(() => {
    if (!editing) return;
    editText = editing.editText ?? "";
    untrack(() => tick().then(() => input?.focus()));
  });
  // As tall as what's in it, up to a point.
  $effect(() => {
    void text;
    if (!input) return;
    input.style.height = "auto";
    input.style.height = `${Math.min(input.scrollHeight, 200)}px`;
  });

  let caret = $state(0);
  let choice = $state(0);
  let dismissed = $state(false);
  // An edit can't carry mentions, and a chat of two has nobody else to name.
  const typed = $derived(!editing && c.kind !== "oneOnOne" && !dismissed ? mentionAt(text, caret) : null);
  const people = $derived(typed ? matchPeople(c.members, typed.query).slice(0, 6) : []);

  function setText(v: string) {
    if (editing) editText = v;
    else chat.setDraft(c.id, { text: v });
  }

  function oninput(e: Event & { currentTarget: HTMLTextAreaElement }) {
    setText(e.currentTarget.value);
    caret = e.currentTarget.selectionStart;
    choice = 0;
    dismissed = false;
  }

  async function pick(p: Person) {
    if (!typed) return;
    const start = typed.start;
    const after = text.slice(caret).replace(/^ /, "");
    chat.setDraft(c.id, { text: `${text.slice(0, start)}@${p.name} ${after}`, mentions: [...draft.mentions, { id: p.id!, name: p.name }] });
    caret = start + p.name.length + 2;
    await tick();
    input?.focus();
    input?.setSelectionRange(caret, caret);
  }

  function submit(done = false) {
    if (!canSend) return;
    if (editing) {
      chat.saveEdit(text);
      return;
    }
    const { quote, images } = draft;
    chat.send($state.snapshot({ text: text.trim(), mentions: mentionsIn(text, draft.mentions), images, quote }));
    if (done && !c.done) {
      // Out of the box, so the next key acts on the next chat.
      input?.blur();
      chat.toggleDone(c);
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (people.length) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        choice = (choice + (e.key === "ArrowDown" ? 1 : -1) + people.length) % people.length;
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        pick(people[choice]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        dismissed = true;
        return;
      }
    }
    if (e.key === "Enter" && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      submit(e.ctrlKey);
    } else if (e.key === "Escape") {
      e.preventDefault();
      if (editing) chat.editing = null;
      else if (draft.quote) chat.setDraft(c.id, { quote: null });
      else input?.blur();
    } else if (e.key === "ArrowUp" && !text && !editing) {
      const mine = chat.thread?.messages.findLast((m) => m.mine && !m.deleted && !m.pending && !m.event);
      if (!mine) return;
      e.preventDefault();
      chat.startEdit(mine);
    }
  }

  async function addImages(files: File[]) {
    const id = c.id;
    const pictures = files.filter((f) => ["image/png", "image/jpeg", "image/gif"].includes(f.type));
    if (pictures.length < files.length) chat.show({ text: `Only PNG, JPEG and GIF pictures can be sent from here. Send other files from ${chat.service}.`, error: true });
    const added = await Promise.all(pictures.map(async (f) => ({ contentType: f.type, data: await base64(f) })));
    const images = [...chat.draft(id).images, ...added];
    if (images.reduce((n, i) => n + (i.data.length * 3) / 4, 0) > MAX_BYTES) chat.show({ text: "Those pictures are too big: 3 MB at most in one message.", error: true });
    else if (added.length) chat.setDraft(id, { images });
  }

  function base64(f: File): Promise<string> {
    return new Promise((done, fail) => {
      const r = new FileReader();
      r.onload = () => done(String(r.result).split(",")[1]);
      r.onerror = () => fail(r.error);
      r.readAsDataURL(f);
    });
  }

  function onpaste(e: ClipboardEvent) {
    const files = [...(e.clipboardData?.files ?? [])];
    // Word and Excel copies carry a picture of themselves beside the text: take the text.
    if (editing || !files.length || e.clipboardData?.getData("text/plain")) return;
    e.preventDefault();
    addImages(files);
  }
</script>

<div
  role="group"
  aria-label="Write a message"
  class="relative shrink-0 border-t border-ink-800 px-4 py-3"
  ondrop={(e) => {
    e.preventDefault();
    if (!editing && e.dataTransfer?.files.length) addImages([...e.dataTransfer.files]);
  }}
>
  {#if people.length}
    <ul data-testid="chat-mentions" class="absolute bottom-full left-4 mb-1 w-64 overflow-hidden rounded-lg border border-ink-700 bg-ink-900 shadow-xl">
      {#each people as p, i (p.id)}
        <li>
          <button data-testid="chat-mention" onmousedown={(e) => e.preventDefault()} onclick={() => pick(p)} class={["w-full truncate px-3 py-1.5 text-left text-sm", i === choice ? "bg-ink-800 text-ink-100" : "text-ink-300"]}>{p.name}</button>
        </li>
      {/each}
    </ul>
  {/if}
  {#if editing}
    <p data-testid="chat-editing" class="mb-2 text-xs text-ink-500">Editing your message · <kbd>Enter</kbd> save · <kbd>Esc</kbd> cancel</p>
  {:else if draft.quote}
    <div data-testid="chat-quoting" class="mb-2 flex items-center gap-2 rounded-md bg-ink-900 py-1 pr-1 pl-2.5 text-xs text-ink-300">
      <Reply size={13} class="shrink-0 text-accent" />
      <span class="min-w-0 flex-1 truncate"><span class="font-semibold">{draft.quote.from}</span> {draft.quote.preview}</span>
      <button data-testid="chat-quoting-cancel" title="Don't quote it (Esc)" aria-label="Don't quote it" onclick={() => chat.setDraft(c.id, { quote: null })} class="icon-btn size-6"><X size={13} /></button>
    </div>
  {/if}
  {#if !editing && draft.images.length}
    <div class="mb-2 flex flex-wrap gap-2">
      {#each draft.images as img, i}
        <span data-testid="chat-picture" class="relative">
          <img src="data:{img.contentType};base64,{img.data}" alt="" class="h-20 rounded border border-ink-700" />
          <button
            data-testid="chat-picture-remove"
            title="Remove"
            aria-label="Remove picture"
            onclick={() => chat.setDraft(c.id, { images: draft.images.filter((_, n) => n !== i) })}
            class="absolute top-1 right-1 rounded-full bg-chrome p-0.5 text-ink-100"><X size={12} /></button
          >
        </span>
      {/each}
    </div>
  {/if}
  <div class="flex items-end gap-2 rounded-lg border border-ink-700 bg-ink-900 px-3 py-1.5 focus-within:border-accent">
    <textarea
      data-testid="chat-input"
      bind:this={input}
      value={text}
      rows="1"
      {oninput}
      {onkeydown}
      {onpaste}
      onselectionchange={(e) => (caret = e.currentTarget.selectionStart)}
      placeholder="Write a message"
      aria-label="Write a message"
      class="min-w-0 flex-1 resize-none bg-transparent py-1.5 text-sm text-ink-100 outline-none select-text"></textarea>
    {#if !editing}
      <input bind:this={picker} type="file" accept="image/png,image/jpeg,image/gif" multiple hidden onchange={(e) => (addImages([...(e.currentTarget.files ?? [])]), (e.currentTarget.value = ""))} />
      <button data-testid="chat-add-picture" title="Add a picture (or paste one)" aria-label="Add a picture" onclick={() => picker?.click()} class="icon-btn"><ImagePlus size={16} /></button>
    {/if}
    <button data-testid="chat-send" title={editing ? "Save (Enter)" : "Send (Enter)"} aria-label={editing ? "Save" : "Send"} disabled={!canSend} onclick={() => submit()} class={["icon-btn", canSend ? "bg-accent text-chrome hover:bg-ink-100 hover:text-chrome" : "opacity-40"]}
      ><SendHorizontal size={16} /></button
    >
  </div>
</div>
