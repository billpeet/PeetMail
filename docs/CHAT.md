# Teams chat

An experiment: a Teams chat client over Microsoft Graph, in its own window (`/chat`, window label `chat`). Whether it stays a window, moves into the main one or becomes its own app is open. For users: `docs/user/chat.md`.

## Shape

- `src-tauri/src/chat/`: Graph calls and commands (`mod.rs`), Graph JSON to our types (`parse.rs`), message HTML in and out (`html.rs`).
- `src/lib/chat.ts` (types, commands, pure list logic), `src/lib/chat.svelte.ts` (the window's state), `src/lib/components/chat/`, `src/routes/chat/`.
- It shares accounts and tokens with mail and nothing else. Moving it into the main window means mounting the same components; splitting it out means taking `auth` along.
- Nothing is stored. A cache would need tables in the mail database, and a new schema version stops older PeetMail builds opening it, which is too much for an experiment.

Permissions are asked for when the user connects, through the same incremental consent as room suggestions: `Chat.ReadWrite` and `User.ReadBasic.All`. Neither needs an administrator by default, but many tenants turn user consent off. Personal Microsoft accounts have no chat API.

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
