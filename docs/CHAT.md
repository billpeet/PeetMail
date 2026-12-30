# Teams chat

An experiment: a Teams chat client over Microsoft Graph, in its own window (`/chat`, window label `chat`). Whether it stays a window, moves into the main one or becomes its own app is open. For users: `docs/user/chat.md`.

## Shape

- `src-tauri/src/chat/` is the same for every service: the commands (`mod.rs`), our types (`model.rs`), what's kept on disk (`store.rs`), and telling the window and the user what arrived (`live.rs`).
- `src-tauri/src/chat/teams/` is what's particular to Teams: Graph calls (`mod.rs`), Graph JSON to our types (`parse.rs`), message HTML in and out (`html.rs`), listening for new messages (`live.rs`).
- `provider.rs` is where the two meet (below).
- `src/lib/chat.ts` (types, commands, pure list logic), `src/lib/chat.svelte.ts` (the window's state), `src/lib/components/chat/`, `src/routes/chat/`.
- It shares accounts and tokens with mail and nothing else. Moving it into the main window means mounting the same components; splitting it out means taking `auth` along.

Permissions are asked for when the user connects, through the same incremental consent as room suggestions: `Chat.ReadWrite` and `User.ReadBasic.All`. Neither needs an administrator by default, but many tenants turn user consent off. Personal Microsoft accounts have no chat API.

### Adding a service

Teams is the only one so far. Another is a variant of `Provider` in `provider.rs` and a module beside `teams/`; the compiler then lists everything it has to answer, except that `accounts` and `AccountId::from_str` there have to be told about it by hand. In the window it needs a name in `SERVICE` (`src/lib/chat.ts`).

- The window knows an account as `teams:3`: the service, and a number that's the service's own business (for Teams, the mail account's).
- The store knows it by a key that survives signing out and in again. Teams' is the bare email address. Any other service's starts with its name and a colon, as in `whatsapp:…`.
- That colon matters. Teams' messages on disk are copies, dropped when they're old and fetched again when `PARSER` goes up. A service that hands a message over once has no second copy, so messages and pictures under a key with a colon are never dropped to make room or to be fetched again (`COPIES` in `store.rs`). A change to how those are stored has to be a migration.
- A service that delivers messages itself saves them to the store, then calls `live::tell_window` and `live::announce`, as `teams/live.rs` does. The chat has to be listed first (`save_list`), and the messages go in with `save_older`: `save_changes` leaves out any older than what's there.

Before the first service that hands messages over once:

- Raise the schema version, so older builds, which don't know about `COPIES`, leave `chat.db` alone.
- When `chat.db` can't be opened, chat runs in memory. Such a service mustn't accept messages then, and the store has no way yet to say so.

Connecting (`ConnectChat.svelte`), the window's title and the "Teams chat" labels in the main window are still written for Teams alone. So are the composer's limits on pictures and the error for a message PeetMail closed on (`store.rs`).

## What's on disk

The window shows `chat.db`, and Teams only brings that up to date. It's a file of its own beside the mail database, because a new schema version there stops older PeetMail builds opening it. If it's damaged or from a newer PeetMail, chat runs in memory instead.

- **Chats and messages.** A chat's cached messages are always an unbroken run up to the newest, with the latest `lastModifiedDateTime` seen. The next fetch asks only for what changed after that, which covers new messages, edits, deletes and reactions. If a full page (50) comes back there may be more, so the run starts over from the newest page. Older messages load from disk, then from Teams.
- **Ahead of time.** After a refresh, new messages for up to 12 inbox chats are fetched, three at a time, so opening one is instant. A refresh only ever follows something the user did.
- **Limits.** Messages go by the same number of days as mail (`cache_days`), pictures at 200 MB, least recently seen first. Signing an account out removes its chats. Like mail, it isn't encrypted.
- **Search.** Messages are indexed by their words and file names (FTS5) as they're cached, so searching covers what's on this PC and not all of Teams. The index holds no copy of the text, and words of deleted messages are wiped from it.
- **Drafts and unsent messages.** A message goes to the outbox table first and is sent from there in order, with or without the window. One that was on its way when PeetMail closed comes back as failed: whether Teams has it isn't known, and sending it twice is worse.

Raise `PARSER` in `store.rs` when `teams/parse.rs` or `teams/html.rs` start producing something different, so cached messages are fetched again.

## Inbox and Done

Teams has no such thing as a finished chat, so this is PeetMail's own, and only on this PC. A chat marked done stays done until somebody else writes in it. My own messages (from the phone too) and events like "Sam added Kim" don't bring it back. Answering doesn't finish a chat by itself; Ctrl+Enter sends and finishes.

A snoozed chat is a done one with a time on it (`wake_at`): it's in Done until then, or until somebody writes. The window brings it back with a timer of its own, and Rust gives a reminder when it's due, with the window open or not. Neither asks Teams anything.

A chat seen for the first time starts in Done if it's read and either I wrote last or it's more than a week old.

## No polling

[Microsoft's rule](https://learn.microsoft.com/en-us/graph/api/resources/teams-api-overview): an app that polls Teams to see whether something changed may do so once a day. More than that breaks the API's terms, and can get the app throttled or suspended. PeetMail's app registration is the one mail signs in with, so a suspension would take mail down too.

So nothing runs on a timer. The window loads when the user opens it, comes back to it (at most every 15 seconds), opens a chat or presses Ctrl+R. With a sync server it also fetches what Microsoft says has changed (below). E2E tests fail if a chat request goes out while neither happens.

Delta queries don't get around this: Graph has none for chats with delegated permissions.

## Live messages

Graph announces changes through a subscription, by calling a public HTTPS address. A desktop app can't have one, but the self-hosted sync server (`docs/SYNC.md`) does. So with settings sync on, messages arrive by themselves (`src-tauri/src/chat/teams/live.rs`); without it nothing changes.

1. PeetMail asks the server for a **hook**: a random address and a secret. It has one per mail account, and all my devices get the same one, because Graph refuses a second subscription to the same thing. The server knows the hook by an HMAC, not by the account.
2. PeetMail subscribes `/users/{id}/chats/getAllMessages` to it (`Chat.ReadWrite`, which it has already).
3. When something changes, Microsoft calls the hook with the names of the chat and the message. The server checks the secret and passes it on to my devices over an open connection (`GET /v1/live`, server-sent events).
4. PeetMail fetches the top of the list of chats and what changed in that one, saves both to `chat.db`, and tells the window (`chat-live`).

A fetch only ever follows an announcement, or having missed some. A message sent from here is announced too, but not fetched again.

**Missing nothing.** Each event has an id, and it counts as heard once PeetMail has dealt with it. After a lost connection the server repeats what came since (it remembers the last 500, in memory). If it can't, it says `gap`, and PeetMail looks at the list once. The same goes for a subscription that had to be made anew. A reconnect where nothing was missed asks Teams nothing.

**Keeping it going.** Subscriptions last three days and are renewed at half that by whichever device is running. Microsoft also calls the hook when it wants one renewed sooner, or has dropped it. A device that signs out, or turns settings sync off, ends the subscription and the hook. The others hear of it and make new ones.

**What the server learns:** which chats have activity and when. Teams' id for a one-on-one chat contains both people's ids. None of it is written to disk or logged. What messages say never goes there: Graph can include the text, encrypted, but we don't ask for it.

**Notifications** come from Rust, so they work with the window closed. A chat is announced once per batch, if it's unread, somebody else wrote, and the chat window isn't in front. What came while PeetMail was closed isn't announced. A muted chat is announced only when a message names me. Teams has its own mute, which apps can't read.

### Not yet known

The tests cover all of this against a fake Graph that follows Microsoft's documentation. Where the documentation contradicts itself or says nothing, only a real tenant can tell:

- One page gives chat subscriptions three days, another 60 minutes. We ask for three days.
- Whether announcements without message content work for all of a user's chats at once. The examples only show them for single chats.
- Whether reactions, and my own messages, are announced.
- Whether Microsoft charges for these, or needs particular licences. The current pages don't mention either.

## Left out

Channels, calls, presence, profile photos, file upload (needs `Files.ReadWrite`), typing indicators (Graph has none), chats with people outside the organisation by address, and Android.
