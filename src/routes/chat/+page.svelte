<script lang="ts">
  // The chat window (opened by `open_chat`, src-tauri/src/chat). Experimental.
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { chat } from "#lib/chat.svelte.js";
  import { bridgeApi, fromKey, olderCount, REACTIONS, serviceOf, SERVICES, type AccountId, type LinkEvent, type LiveChange, type LiveStatus, type Older, type Provider, type Queued, type Sent } from "#lib/chat.js";
  import { keymap, type Binding } from "#lib/keys.svelte.js";
  import ChatList from "#lib/components/chat/ChatList.svelte";
  import ChatThread from "#lib/components/chat/ChatThread.svelte";
  import Jump from "#lib/components/chat/Jump.svelte";
  import ConnectChat from "#lib/components/chat/ConnectChat.svelte";
  import NewChat from "#lib/components/chat/NewChat.svelte";
  import Ask from "#lib/components/chat/Ask.svelte";
  import LinkPhone from "#lib/components/chat/LinkPhone.svelte";
  import SnoozePicker from "#lib/components/SnoozePicker.svelte";
  import ShortcutList from "#lib/components/ShortcutList.svelte";

  let input: HTMLTextAreaElement | undefined = $state();
  let thread: ChatThread | undefined = $state();
  /** Unlinking a phone deletes its messages here too. */
  let forget = $state(false);
  // Asked anew each time: it's for good.
  $effect(() => {
    if (chat.overlay !== "unlink") forget = false;
  });

  const snoozing = $derived(chat.chats.find((c) => c.key === chat.snoozing) ?? null);
  const moving = $derived(chat.accounts?.find((a) => a.id === chat.moving) ?? null);
  const older = $derived(chat.older.find((o) => o.accountId === chat.adding) ?? null);
  const unlinking = $derived(chat.accounts?.find((a) => a.id === chat.unlinking) ?? null);

  const base = () => chat.connected.length > 0 && chat.overlay === null;
  const phones = (p: Provider) => chat.connected.filter((a) => a.provider === p);
  const bridgeable = () => chat.accounts?.filter((a) => a.bridgeable) ?? [];
  const offering = () => chat.older.filter((o) => o.state !== "adding" && o.messages + o.pictures > 0);
  const inChat = () => base() && !!chat.open;
  const onChat = () => base() && !!chat.current;
  const onMessage = () => inChat() && !!chat.target;

  const write = () => requestAnimationFrame(() => chat.overlay === null && input?.focus());

  $effect(() => {
    if (chat.handed) write();
  });

  let runnable = $state.raw<Binding[]>([]);
  function jump() {
    runnable = keymap.active();
    chat.overlay = "jump";
  }

  /** As in mail, an opened chat leaves the keys working (e, j, q…); Enter again starts writing. */
  function enter() {
    if (chat.open && chat.openKey === chat.cursorKey) input?.focus();
    // Not one that has left the list since it was highlighted.
    else if (chat.current) chat.openChat(chat.current.key);
  }

  onMount(() => {
    document.body.dataset.view = "chat";
    // Listening first: a message still going out from before may land while this loads.
    const listening = Promise.all([
      listen<Sent>("chat-sent", (e) => chat.sent(e.payload)),
      listen<Queued>("chat-queued", (e) => chat.queued(e.payload)),
      listen("chat-handed", () => void chat.takeHanded()),
      listen<LiveChange>("chat-live", (e) => chat.arrived(e.payload)),
      listen<LiveStatus & { accountId: AccountId }>("chat-live-status", (e) => chat.liveStatus(e.payload)),
      listen<LinkEvent>("chat-link", (e) => chat.linked(e.payload)),
      listen("chat-bridge", () => chat.lookLinkable()),
      listen<string>("chat-bridge-stays", (e) => chat.staysOff(e.payload)),
      listen<Older[]>("chat-bridge-older", (e) => (chat.older = e.payload)),
      listen("chat-wanted", () => chat.showWanted()),
      listen("chat-accounts", () => chat.accountsChanged()),
    ]);
    listening.finally(() => {
      chat.init();
      bridgeApi.older().then((o) => (chat.older = o), () => {});
    });
    const unregister = keymap.register([
      { id: "chat.down", keys: "j", label: "Next chat", group: "Chats", when: base, run: () => chat.moveCursor(1) },
      { id: "chat.up", keys: "k", label: "Previous chat", group: "Chats", when: base, run: () => chat.moveCursor(-1) },
      { id: "chat.down.arrow", keys: "ArrowDown", label: "Next chat", group: "Chats", when: base, run: () => chat.moveCursor(1) },
      { id: "chat.up.arrow", keys: "ArrowUp", label: "Previous chat", group: "Chats", when: base, run: () => chat.moveCursor(-1) },
      { id: "chat.open", keys: "Enter", label: "Open chat; again to write", group: "Chats", when: base, run: enter },
      { id: "chat.done", keys: "e", label: "Done (in Done: back to Inbox)", group: "Chats", when: onChat, run: () => chat.toggleDone() },
      { id: "chat.snooze", keys: "h", label: "Snooze", group: "Chats", when: onChat, run: () => chat.askSnooze() },
      { id: "chat.unread", keys: "u", label: "Toggle read", group: "Chats", when: onChat, run: () => chat.toggleUnread() },
      { id: "chat.mute", keys: "m", label: "Mute, or hear from it again", group: "Chats", when: onChat, run: () => chat.toggleMute() },
      { id: "chat.undo", keys: "z", label: "Undo", group: "Chats", when: () => base() && !!chat.undoable, run: () => chat.undo() },
      { id: "chat.inbox", keys: "g i", label: "Go to inbox", group: "Chats", when: base, run: () => chat.setView("inbox") },
      { id: "chat.view.done", keys: "g e", label: "Go to Done", group: "Chats", when: base, run: () => chat.setView("done") },
      { id: "chat.view.next", keys: "Tab", label: "Switch between Inbox and Done", group: "Chats", when: base, run: () => chat.setView(chat.view === "inbox" ? "done" : "inbox") },
      { id: "chat.jump", keys: "ctrl+k", label: "Search, or run a command", group: "Chats", when: base, run: jump },
      { id: "chat.new", keys: "c", label: "New chat", group: "Chats", when: base, run: () => (chat.overlay = "new") },
      { id: "chat.search", keys: "/", label: "Search chats, people and messages", group: "Chats", when: base, run: jump },
      { id: "chat.account.next", keys: "a", label: "Show one account at a time, then all", group: "Chats", when: () => base() && chat.connected.length > 1, run: () => chat.nextAccount() },
      ...(["whatsapp", "signal"] as const).flatMap((p) => [
        { id: `chat.${p}.link`, keys: "", label: `Link a phone with ${SERVICES[p].name}`, group: "Chats", when: () => base() && chat.linkable.includes(p), run: () => chat.askLink(p) },
        { id: `chat.${p}.unlink`, keys: "", label: `Unlink this ${SERVICES[p].name} phone`, group: "Chats", when: () => base() && phones(p).length === 1, run: () => chat.askUnlink(phones(p)[0].id) },
      ]),
      { id: "chat.bridge", keys: "", label: "Use your chat bridge on this PC", group: "Chats", when: () => base() && bridgeable().length === 1, run: () => chat.askBridge(bridgeable()[0].id) },
      { id: "chat.older", keys: "", label: "Add this PC's older WhatsApp messages for your other PCs", group: "Chats", when: () => base() && offering().length === 1, run: () => chat.askOlder(offering()[0].accountId) },
      { id: "chat.refresh", keys: "ctrl+r", label: "Check for new messages", group: "Chats", when: base, run: () => chat.refresh() },

      { id: "chat.write", keys: "r", label: "Write a message", group: "Messages", when: inChat, run: () => input?.focus() },
      { id: "chat.message.up", keys: "K", label: "Select the message above", group: "Messages", when: onMessage, run: () => chat.moveMessage(-1) },
      { id: "chat.message.down", keys: "J", label: "Select the message below", group: "Messages", when: onMessage, run: () => chat.moveMessage(1) },
      { id: "chat.page.up", keys: "PageUp", label: "Scroll up", group: "Messages", when: inChat, run: () => thread?.page(-1) },
      { id: "chat.page.down", keys: "PageDown", label: "Scroll down", group: "Messages", when: inChat, run: () => thread?.page(1) },
      { id: "chat.latest", keys: "G", label: "Go to the latest message", group: "Messages", when: inChat, run: () => thread?.latest() },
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
      { id: "chat.edit", keys: "E", label: "Edit your message", group: "Messages", when: () => onMessage() && chat.target!.mine, run: () => chat.startEdit(chat.target!) },
      { id: "chat.delete", keys: "#", label: "Delete your message", group: "Messages", when: () => onMessage() && chat.target!.mine, run: () => chat.remove(chat.target!) },

      { id: "chat.help", keys: "?", label: "Keyboard shortcuts", group: "Window", run: () => (chat.overlay = chat.overlay === "help" ? null : "help") },
      { id: "chat.close", keys: "ctrl+w", label: "Close the chat window", group: "Window", run: () => (chat.flushDrafts(), getCurrentWindow().close()) },
      { id: "chat.escape.overlay", keys: "Escape", label: "Close dialog", group: "Window", when: () => chat.overlay !== null, run: () => (chat.overlay = null) },
      { id: "chat.escape.message", keys: "Escape", label: "Clear the selected message", group: "Messages", when: () => inChat() && (chat.messageId !== null || chat.reactingTo !== null), run: () => {
        if (chat.reactingTo) chat.reactingTo = null;
        else chat.messageId = null;
      } },
      { id: "chat.escape.connect", keys: "Escape", label: "Don't connect this account", group: "Chats", when: () => base() && chat.connecting !== null, run: () => (chat.connecting = null) },
      { id: "chat.escape.chat", keys: "Escape", label: "Close the chat", group: "Chats", when: () => inChat() && chat.messageId === null && chat.reactingTo === null, run: () => chat.closeChat() },
    ]);
    return () => {
      unregister();
      listening.then((stops) => stops.forEach((stop) => stop()));
    };
  });
</script>

<svelte:window onfocus={() => chat.refocus()} onblur={() => chat.flushDrafts()} onpagehide={() => chat.flushDrafts()} ondragover={(e) => e.preventDefault()} ondrop={(e) => e.preventDefault()} />

<div data-testid="chat" class="flex h-full bg-ink-950 text-ink-100">
  {#if chat.accounts === null}
    <!-- a local query; nothing to show -->
  {:else if !chat.connected.length}
    <div class="flex-1"><ConnectChat /></div>
  {:else}
    <ChatList onsearch={jump} />
    <main class="flex min-w-0 flex-1 flex-col">
      {#each chat.errors as e (e.accountId)}
        <div data-testid="chat-error" class="flex items-center gap-3 border-b border-danger/40 bg-danger-surface px-4 py-2 text-sm text-danger">
          <span class="min-w-0 flex-1 select-text">{chat.shown.length > 1 ? `${chat.labelOf(e.accountId)}: ` : ""}{e.text}</span>
          <button data-testid="chat-error-retry" onclick={() => chat.refresh([e.accountId])} class="shrink-0 underline">Try again</button>
        </div>
      {/each}
      {#if chat.connecting}
        <div class="min-h-0 flex-1 overflow-y-auto"><ConnectChat /></div>
      {:else if chat.open}
        {#key chat.opened}<ChatThread c={chat.open} bind:input bind:this={thread} />{/key}
      {:else}
        <div class="grid flex-1 place-items-center text-sm text-ink-500"><p><kbd>Enter</kbd> open · <kbd>e</kbd> done · <kbd>h</kbd> snooze · <kbd>/</kbd> search · <kbd>?</kbd> all keys</p></div>
      {/if}
    </main>
  {/if}
</div>

{#if chat.overlay === "jump"}<Jump active={runnable} onopen={write} />{/if}
{#if chat.overlay === "snooze" && snoozing}<SnoozePicker target={snoozing.title} onchoose={(at) => chat.snooze(at)} onclose={() => (chat.overlay = null)} />{/if}
{#if chat.overlay === "new"}<NewChat onopen={write} />{/if}
{#if chat.overlay === "link"}<LinkPhone />{/if}
{#if chat.overlay === "delete" && chat.deleting}
  <Ask testid="chat-ask-delete" title="Delete this message for everyone?" action="Delete" onyes={() => chat.confirmDelete()}>
    <p>{serviceOf(fromKey(chat.deleting.chat).accountId).name} can't bring it back.</p>
  </Ask>
{/if}
{#if chat.overlay === "unlink" && unlinking}
  <Ask testid="chat-ask-unlink" title="Unlink {unlinking.name}?" action="Unlink" onyes={() => chat.unlink(forget)}>
    {#if unlinking.bridged}
      <p>Your chat bridge lets go of this phone, so <strong>none of your PCs</strong> sends or receives its {SERVICES[unlinking.provider].name} messages any more. Nothing changes on your phone.</p>
    {:else}
      <p>PeetMail stops sending and receiving its {SERVICES[unlinking.provider].name} messages. Nothing changes on your phone.</p>
    {/if}
    <label class="flex items-start gap-2"><input data-testid="chat-unlink-forget" type="checkbox" bind:checked={forget} class="mt-0.5" /><span>Also delete its messages from this PC. {#if unlinking.bridged}Your other PCs keep theirs.{/if} {SERVICES[unlinking.provider].phone?.forget}</span></label>
  </Ask>
{/if}
{#if chat.overlay === "bridge" && moving}
  <Ask testid="chat-ask-bridge" title="Use your chat bridge for {moving.name}?" action={chat.movingNow ? "Changing over…" : "Use the bridge"} busy={chat.movingNow} onyes={() => chat.useBridge()}>
    <p>This PC gets its {SERVICES[moving.provider].name} messages through your chat bridge from now on, as your other PCs do. It keeps the messages it has, and your phone stops listing it as a linked device.</p>
    <p>If your bridge isn't linked to this phone yet, you scan a code for it first.</p>
  </Ask>
{/if}
{#if chat.overlay === "older" && older}
  <Ask testid="chat-ask-older" title="Add this PC's older messages?" action="Add them" onyes={() => chat.answerOlder("add")}>
    <p>This PC has <strong>{olderCount(older)}</strong> from WhatsApp that aren't on your sync server, mostly from before your chat bridge was linked. Your other PCs may not have them. This one can add them, encrypted.</p>
    <p>Do this on the PC that's had WhatsApp the longest. Another one then only adds what's still missing.</p>
    <button data-testid="chat-ask-older-never" onclick={() => chat.answerOlder("decline")} class="text-ink-500 underline hover:text-ink-100">Don't ask again on this PC</button>
  </Ask>
{/if}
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
    class={["fixed bottom-24 left-1/2 z-40 -translate-x-1/2 rounded-md border px-4 py-2 text-sm shadow-xl select-text", chat.toast.error ? "border-danger/40 bg-danger-surface text-danger" : "border-ink-700 bg-ink-800 text-ink-100"]}
  >
    {chat.toast.text}
    {#if chat.toast.undo && chat.overlay === null}<button data-testid="chat-undo" onclick={() => chat.undo()} class="ml-3 text-ink-500 hover:text-ink-100"><kbd>z</kbd> undo</button>{/if}
  </div>
{/if}
