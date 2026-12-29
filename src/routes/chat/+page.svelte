<script lang="ts">
  // The Teams chat window (opened by `open_chat`, src-tauri/src/chat). Experimental.
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { chat } from "#lib/chat.svelte.js";
  import { REACTIONS } from "#lib/chat.js";
  import { keymap } from "#lib/keys.svelte.js";
  import ChatList from "#lib/components/chat/ChatList.svelte";
  import ChatThread from "#lib/components/chat/ChatThread.svelte";
  import ConnectChat from "#lib/components/chat/ConnectChat.svelte";
  import NewChat from "#lib/components/chat/NewChat.svelte";
  import ShortcutList from "#lib/components/ShortcutList.svelte";

  let filterInput: HTMLInputElement | undefined = $state();
  let input: HTMLTextAreaElement | undefined = $state();

  const base = () => !!chat.account?.connected && chat.overlay === null;
  const inChat = () => base() && !!chat.open;
  const onMessage = () => inChat() && !!chat.target;

  async function openCursor() {
    if (!chat.cursorId) return;
    chat.openChat(chat.cursorId);
    // The composer is there as soon as the chat is open; its messages can still be loading.
    await Promise.resolve();
    requestAnimationFrame(() => input?.focus());
  }

  onMount(() => {
    document.body.dataset.view = "chat";
    chat.init();
    return keymap.register([
      { id: "chat.down", keys: "j", label: "Next chat", group: "Chats", when: base, run: () => chat.moveCursor(1) },
      { id: "chat.up", keys: "k", label: "Previous chat", group: "Chats", when: base, run: () => chat.moveCursor(-1) },
      { id: "chat.down.arrow", keys: "ArrowDown", label: "Next chat", group: "Chats", when: base, run: () => chat.moveCursor(1) },
      { id: "chat.up.arrow", keys: "ArrowUp", label: "Previous chat", group: "Chats", when: base, run: () => chat.moveCursor(-1) },
      { id: "chat.open", keys: "Enter", label: "Open chat", group: "Chats", when: base, run: openCursor },
      { id: "chat.new", keys: "c", label: "New chat", group: "Chats", when: base, run: () => (chat.overlay = "new") },
      { id: "chat.filter", keys: "/", label: "Find a chat", group: "Chats", when: base, run: () => filterInput?.focus() },
      { id: "chat.refresh", keys: "ctrl+r", label: "Check for new messages", group: "Chats", when: base, run: () => chat.refresh() },

      { id: "chat.write", keys: "r", label: "Write a message", group: "Messages", when: inChat, run: () => input?.focus() },
      { id: "chat.message.up", keys: "K", label: "Select the message above", group: "Messages", when: onMessage, run: () => chat.moveMessage(-1) },
      { id: "chat.message.down", keys: "J", label: "Select the message below", group: "Messages", when: onMessage, run: () => chat.moveMessage(1) },
      { id: "chat.quote", keys: "q", label: "Reply with a quote", group: "Messages", when: onMessage, run: () => (chat.quote(chat.target!), input?.focus()) },
      { id: "chat.react", keys: "+", label: "React", group: "Messages", when: onMessage, run: () => (chat.reactingTo = chat.target!.id) },
      ...REACTIONS.map((emoji, i) => ({
        id: `chat.react.${i + 1}`,
        keys: String(i + 1),
        label: `React with ${emoji}`,
        group: "Messages",
        when: () => inChat() && chat.reactingTo !== null,
        run: () => {
          const m = chat.thread?.messages.find((x) => x.id === chat.reactingTo);
          if (m) chat.react(m, emoji);
        },
      })),
      { id: "chat.edit", keys: "e", label: "Edit your message", group: "Messages", when: () => onMessage() && chat.target!.mine, run: () => chat.startEdit(chat.target!) },
      { id: "chat.delete", keys: "#", label: "Delete your message", group: "Messages", when: () => onMessage() && chat.target!.mine, run: () => chat.remove(chat.target!) },
      { id: "chat.undo", keys: "z", label: "Undo a delete", group: "Messages", when: () => base() && !!chat.toast?.undo, run: () => chat.undo() },

      { id: "chat.help", keys: "?", label: "Keyboard shortcuts", group: "Window", run: () => (chat.overlay = chat.overlay === "help" ? null : "help") },
      { id: "chat.close", keys: "ctrl+w", label: "Close the chat window", group: "Window", run: () => getCurrentWindow().close() },
      { id: "chat.escape.overlay", keys: "Escape", label: "Close dialog", group: "Window", when: () => chat.overlay !== null, run: () => (chat.overlay = null) },
      { id: "chat.escape.message", keys: "Escape", label: "Clear the selected message", group: "Messages", when: () => inChat() && (chat.messageId !== null || chat.reactingTo !== null), run: () => {
        if (chat.reactingTo) chat.reactingTo = null;
        else chat.messageId = null;
      } },
    ]);
  });
</script>

<svelte:window onfocus={() => chat.refocus()} ondragover={(e) => e.preventDefault()} ondrop={(e) => e.preventDefault()} />

<div data-testid="chat" class="flex h-full bg-ink-950 text-ink-100">
  {#if chat.accounts === null}
    <!-- a local query; nothing to show -->
  {:else if !chat.account?.connected}
    <div class="flex-1"><ConnectChat /></div>
  {:else}
    <ChatList bind:filterInput />
    <main class="flex min-w-0 flex-1 flex-col">
      {#if chat.error}
        <div data-testid="chat-error" class="flex items-center gap-3 border-b border-red-900/60 bg-red-950/80 px-4 py-2 text-sm text-red-200">
          <span class="min-w-0 flex-1 select-text">{chat.error}</span>
          <button data-testid="chat-error-retry" onclick={() => chat.refresh()} class="shrink-0 underline">Try again</button>
        </div>
      {/if}
      {#if chat.open}
        {#key chat.open.id}<ChatThread c={chat.open} bind:input />{/key}
      {:else}
        <div class="grid flex-1 place-items-center text-sm text-ink-500"><p><kbd>j</kbd> <kbd>k</kbd> choose a chat · <kbd>Enter</kbd> open · <kbd>c</kbd> new chat · <kbd>?</kbd> shortcuts</p></div>
      {/if}
    </main>
  {/if}
</div>

{#if chat.overlay === "new"}<NewChat />{/if}
{#if chat.overlay === "help"}
  <div data-testid="chat-help" role="presentation" onclick={(e) => e.target === e.currentTarget && (chat.overlay = null)} class="fixed inset-x-0 top-(--chrome-top) bottom-0 z-20 grid place-items-center bg-black/60">
    <div class="max-h-full w-[560px] overflow-y-auto rounded-xl border border-ink-700 bg-ink-900 p-6 shadow-2xl">
      <h2 class="mb-4 text-sm font-semibold text-ink-100">Keyboard shortcuts</h2>
      <ShortcutList />
    </div>
  </div>
{/if}
{#if chat.toast}
  <div
    data-testid="chat-toast"
    role="status"
    class={["fixed bottom-24 left-1/2 z-40 -translate-x-1/2 rounded-md border px-4 py-2 text-sm shadow-xl select-text", chat.toast.error ? "border-red-900/60 bg-red-950/90 text-red-200" : "border-ink-700 bg-ink-800 text-ink-100"]}
  >
    {chat.toast.text}
    {#if chat.toast.undo}<button data-testid="chat-undo" onclick={() => chat.undo()} class="ml-3 text-ink-500 hover:text-ink-100"><kbd>z</kbd> undo</button>{/if}
  </div>
{/if}
