# Teams chat

An experiment: a Teams chat client over Microsoft Graph, in its own window (`/chat`, window label `chat`). Whether it stays a window, moves into the main one or becomes its own app is open. For users: `docs/user/chat.md`.

## Shape

- `src-tauri/src/chat/`: Graph calls and commands (`mod.rs`), Graph JSON to our types (`parse.rs`), message HTML in and out (`html.rs`), what's kept on disk (`store.rs`).
- `src/lib/chat.ts` (types, commands, pure list logic), `src/lib/chat.svelte.ts` (the window's state), `src/lib/components/chat/`, `src/routes/chat/`.
- It shares accounts and tokens with mail and nothing else. Moving it into the main window means mounting the same components; splitting it out means taking `auth` along.

Permissions are asked for when the user connects, through the same incremental consent as room suggestions: `Chat.ReadWrite` and `User.ReadBasic.All`. Neither needs an administrator by default, but many tenants turn user consent off. Personal Microsoft accounts have no chat API.

## What's on disk

The window shows `chat.db`, and Teams only brings that up to date. It's a file of its own beside the mail database, because a new schema version there stops older PeetMail builds opening it. If it's damaged or from a newer PeetMail, chat runs in memory instead.

- **Chats and messages.** A chat's cached messages are always an unbroken run up to the newest, with the latest `lastModifiedDateTime` seen. The next fetch asks only for what changed after that, which covers new messages, edits, deletes and reactions. If a full page (50) comes back there may be more, so the run starts over from the newest page. Older messages load from disk, then from Teams.
- **Ahead of time.** After a refresh, new messages for up to 12 inbox chats are fetched, three at a time, so opening one is instant. A refresh only ever follows something the user did.
- **Limits.** Messages go by the same number of days as mail (`cache_days`), pictures at 200 MB, least recently seen first. Signing an account out removes its chats. Like mail, it isn't encrypted.
- **Search.** Messages are indexed by their words and file names (FTS5) as they're cached, so searching covers what's on this PC and not all of Teams. The index holds no copy of the text, and words of deleted messages are wiped from it.
- **Drafts and unsent messages.** A message goes to the outbox table first and is sent from there in order, with or without the window. One that was on its way when PeetMail closed comes back as failed: whether Teams has it isn't known, and sending it twice is worse.

Raise `PARSER` in `store.rs` when `parse.rs` or `html.rs` start producing something different, so cached messages are fetched again.

## Inbox and Done

Teams has no such thing as a finished chat, so this is PeetMail's own, and only on this PC. A chat marked done stays done until somebody else writes in it. My own messages (from the phone too) and events like "Sam added Kim" don't bring it back. Answering doesn't finish a chat by itself; Ctrl+Enter sends and finishes.

A snoozed chat is a done one with a time on it (`wake_at`): it's in Done until then, or until somebody writes. The window brings it back with a timer of its own, which asks Teams nothing. With the window closed nothing happens until it's next opened; there are no notifications for chat yet.

A chat seen for the first time starts in Done if it's read and either I wrote last or it's more than a week old.

## No polling

[Microsoft's rule](https://learn.microsoft.com/en-us/graph/api/resources/teams-api-overview): an app that polls Teams to see whether something changed may do so once a day. More than that breaks the API's terms, and can get the app throttled or suspended. PeetMail's app registration is the one mail signs in with, so a suspension would take mail down too.

So nothing runs on a timer. The window loads when the user opens it, comes back to it (at most every 15 seconds), opens a chat or presses Ctrl+R. An E2E test fails if a chat request goes out while the user does nothing.

Delta queries don't get around this: Graph has none for chats with delegated permissions.

## Live messages: the next step, if this goes further

Graph pushes changes through a subscription (`/users/{id}/chats/getAllMessages`, delegated `Chat.ReadWrite`), delivered to a public HTTPS webhook. A desktop app can't be one, but the self-hosted sync server (`docs/SYNC.md`) already has a public address and a login per user:

1. PeetMail creates the subscription with the server's webhook as `notificationUrl`, and renews it while it runs (an hour at most unless a lifecycle notification URL is given too).
2. Microsoft calls the server. Without resource data the call names only the chat and message; with it, the content is encrypted to a key the client makes, so the server couldn't read it either.
3. The server passes it to that user's devices over an open connection (SSE or a WebSocket), and PeetMail fetches the message, which isn't polling.

That gives live messages and notifications to people who run a sync server, and leaves everyone else with what there is now.

## Left out

Channels, calls, presence, profile photos, file upload (needs `Files.ReadWrite`), typing indicators (Graph has none), chats with people outside the organisation by address, notifications, and Android.
