# Chat

An experiment: Teams (over Microsoft Graph), WhatsApp and Signal (as a linked device), in a window of their own (`/chat`, window label `chat`). Whether it stays a window, moves into the main one or becomes its own app is open. For users: `docs/user/chat.md`. A plan to have one linked device for all your PCs, on your own server: [CHAT-BRIDGE.md](CHAT-BRIDGE.md).

## Shape

- `src-tauri/src/chat/` is the same for every service: the commands (`mod.rs`), our types (`model.rs`), what's kept on disk (`store.rs`), and telling the window and the user what arrived (`live.rs`).
- `src-tauri/src/chat/teams/` is what's particular to Teams: Graph calls (`mod.rs`), Graph JSON to our types (`parse.rs`), message HTML in and out (`html.rs`), listening for new messages (`live.rs`).
- `src-tauri/src/chat/whatsapp/` is the same for WhatsApp (below), and `signal/` for Signal.
- `kept.rs` is what's stored for services that hand a message over once (WhatsApp, Signal), `content.rs` what their messages are made of, and `phone.rs` what linking a phone takes: the code to scan, session files, letting go of what disappears.
- `provider.rs` is where they meet the rest.
- `src/lib/chat.ts` (types, commands, pure list logic), `src/lib/chat.svelte.ts` (the window's state), `src/lib/components/chat/`, `src/routes/chat/`.
- Teams shares accounts and tokens with mail, and nothing else does. Moving it into the main window means mounting the same components; splitting it out means taking `auth` along.

Teams' permissions are asked for when the user connects, through the same incremental consent as room suggestions: `Chat.ReadWrite` and `User.ReadBasic.All`. Neither needs an administrator by default, but many tenants turn user consent off. Personal Microsoft accounts have no chat API.

### One list for every account

The window holds the chats of every connected account at once and shows those of the accounts that aren't hidden (`chatVisibility`, the same class mail's legend uses). Rust knows nothing of this: commands and events are each about one account.

- In the window a chat goes by its `ChatKey`, account and id together. An id alone isn't enough, since two Teams accounts can be in the same chat. Drafts, loaded messages and the outbox go by it too, so whatever's done to a chat goes to the account it came from, whichever others are on screen.
- A dialog holds on to the chat it was opened about (`snoozing`, `deleting`). What's highlighted or open can change under it.
- When a WhatsApp chat gets another id, everything kept about it moves in one step (`#rename`), and the thread on screen stays the same one, with the cursor in it.
- An account's number is never given to another (`account_id_floor` for mail accounts, `AUTOINCREMENT` for phones), so work under way for one that's gone can't end up in the next.
- What can go wrong is kept per account (`feeds`): one service being down says so and leaves the others alone.
- A hidden account is read from disk and still hears what arrives, for the number beside it. It isn't asked for anything until it's shown, and then at most every 15 seconds, as when the window comes back to the front.
- People are looked up at every account on screen. Results go in the order they come, so a slow answer can't change what Enter is about to choose.

### Adding a service

A variant of `Provider` in `provider.rs` and a module beside `teams/`, `whatsapp/` and `signal/`; the compiler then lists everything it has to answer, except that `accounts` and `AccountId::from_str` there have to be told about it by hand. In the window it needs an entry in `SERVICES` (`src/lib/chat.ts`), which says what it's called and what it can't do.

- The window knows an account as `teams:3`: the service, and a number that's the service's own business (for Teams, the mail account's).
- The store knows it by a key that survives signing out and in again. Teams' is the bare email address. Any other service's starts with its name and a colon, as in `whatsapp:…`. One linked to a phone has a row in `links`, and is told about in `Store::all_links`.
- That colon matters. Teams' messages on disk are copies, dropped when they're old and fetched again when `PARSER` goes up. A service that hands a message over once has no second copy, so messages and pictures under a key with a colon are never dropped to make room or to be fetched again (`COPIES` in `store.rs`). A change to how those are stored has to be a migration.
- A service that delivers messages itself saves them to the store, then calls `live::tell_window` and `live::announce`, as `teams/live.rs` does. The chat has to be listed first (`save_list`), and the messages go in with `save_older`: `save_changes` leaves out any older than what's there.

- When `chat.db` can't be opened, chat runs in memory. A service that hands messages over once mustn't accept any then: ask `Store::durable` first.
- A message can name people whose names aren't known yet. Stored text holds a token there (`names.rs`), and the store fills in the name when it's read.

## What's on disk

The window shows `chat.db`, and the services only bring that up to date. What follows is about Teams; the differences of the others are under their names. It's a file of its own beside the mail database, because a new schema version there stops older PeetMail builds opening it. If it's damaged or from a newer PeetMail, chat runs in memory instead.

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

## WhatsApp

PeetMail links to the user's phone as WhatsApp Web does, with [whatsapp-rust](https://github.com/jlucaso1/whatsapp-rust), pinned to an exact version. Desktop only.

**In two halves.** `bridge/whatsapp/` has the library: it connects (`device.rs`), sends (`line.rs`) and says what happens in words of its own (`say.rs`), WhatsApp's own messages unchanged inside. `src-tauri/src/chat/whatsapp/` stores and shows what it hears (`Session::on_event`). For a PC that's linked itself both are in the app. With a [chat bridge](CHAT-BRIDGE.md) the first half runs there, as a program of its own, and the same events come out of its log.

**It isn't allowed.** There's no official way in for a personal account, and WhatsApp's terms forbid unofficial clients. It could restrict or ban the number. The user is told so before the code shows. So PeetMail does only what a person at a keyboard would:

- Nothing goes out unless the user did something: sent, reacted, opened a chat. The exceptions are asking what a group is called, once, one group a second at most whoever wants to know (`look_at_group`), and asking once per run whether read receipts are off, before the first one goes out. Who joins or leaves a group comes from the notice itself.
- No typing indicators and no presence, so nobody sees PeetMail online and the phone keeps notifying.
- A number is looked up only when a chat with it is started, never while it's typed.
- The device calls itself PeetMail on the phone's list.
- Logged out, restricted, replaced, refused or told to slow down (429, after which the library would connect again by itself), it stops, says why, and stays stopped over restarts until the user presses **Connect again** (`Session::stop` in `link.rs`). Never add a retry there. A lost network is different, and reconnects by itself.

**Everything comes once.** The phone sends its history when it's linked, and WhatsApp drops a message once a device says it has it. So PeetMail says so only after the message is committed to `chat.db` (`Keeper` in `device.rs`, `Session::store`), and accepts none while `chat.db` is in memory. The raw message is kept with it, for quoting, downloading its picture and showing later what we can't today. Only linking again brings history back, and then only as far as the phone sends. Each part of that history is announced once too: the announcement stays in `history_parts` until its part is in, and is tried again whenever PeetMail connects, ten times at most.

**Things come out of order.** An edit or deletion can overtake the history its message is in; it waits in `early`. Clearing, deleting, archiving or reading a chat on the phone arrives with the last message it was about, and never touches what came after (`through` in `device.rs`): this is the only copy. Of messages in that same second only those it names count. What was cleared or deleted is remembered (`cleared`, `removed`), so history that comes later can't bring it back. Starred messages go with the rest when a chat is cleared, also when the phone kept them.

**Sent means the server said so.** The library reports a send as done once it's on its way, and a refusal only as an event. `Acks` in `line.rs` matches the two. Without an answer in 30 seconds it counts as not sent; trying again uses the same id, so nobody gets it twice, and an answer to the earlier try isn't taken for the new one's. Told that a message is too much (429), it stops as above. While WhatsApp stops the user from writing to people who haven't written to them, PeetMail doesn't try.

**Gone means gone.** Every write checks that the account is still there, so history still coming in can't bring back what the user deleted. The library holds on to its hooks for good, so those hold the session weakly: otherwise its file stays open, and Windows doesn't delete an open file. Files left behind go at the next start. Copies made to open an attachment are listed in `opened` and go with their message.

**Who's who.** WhatsApp names people by number (`…@s.whatsapp.net`) or by an id that hides it (`…@lid`), sometimes both for one person. `aliases` pairs them up as WhatsApp gives them away; a chat that began under a hidden id moves to the number when that's known, and merges if both exist (`db.rs`). Messages go to whichever id WhatsApp used last (`chats.address`), and in a group that hides numbers a quote of my own message uses my hidden id (`wa_self_in`), as do mentions of others. The library knows which groups do; when the hidden id isn't known, the message isn't sent. A saved contact's name comes before the one they gave themselves, then the number.

**Trust.** Only the sender's own edits and deletions count, or a group administrator's deletion. Everything in a message is text until `parse.rs` makes markup of it.

**Keys.** The library keeps its session in `whatsapp-<n>.db`. The private keys in it are taken out on the way (`keys.rs`), sealed as sign-ins are, and kept in `chat.db`. The library's other secrets, for conversations under way, are in that file as they are.

**Logs.** The library's own lines go to the local log only, warnings and up, with long numbers removed (`crash.rs`).

**Tests** use a fake phone (`tests/harness/fake-whatsapp.ts`, `PEETMAIL_WHATSAPP_URL`), which replaces the library and nothing else, with a chat bridge or without. What it can't show is how the real one behaves. Never seen with the real one so far: a message from somebody else arriving, a refused message, history that was cut off, two people in one group using the same message id (only the first is kept), a mention or quote in a group that hides numbers, a ban.

Left out: status updates, calls, channels, making or managing groups, sending anything but text and pictures, voting in polls, and view-once messages (they say to look on the phone). Mute goes from the phone to PeetMail and not back, and archiving on the phone moves a chat to Done, but not the other way.

## Signal

PeetMail links to the user's phone as Signal Desktop does. Desktop only.

**A program of its own.** `signal-helper/` (Go) does the talking: [signalmeow](https://github.com/mautrix/signal), the client inside a well-used Matrix bridge, on Signal's own libsignal. Both are AGPL-3.0, so they aren't linked into PeetMail, which is MIT: PeetMail starts the program and they exchange lines of JSON over its stdin and stdout. Its source and licence are in that folder, and whoever gets the program has to be able to get those. `signal-helper/build.sh linux|windows` builds it in a container into `signal-helper/out/`, where debug builds find it. Without the program, PeetMail doesn't offer Signal.

**In the installers.** `.github/workflows/signal-helper.yml` builds it for both systems, on Linux, and `src-tauri/tauri.programs.conf.json` puts it (and `peetmail-cli`) beside `peetmail` with its licence (about 15 MB more to download). That file is only merged in by the workflows, so a local `tauri build` doesn't need the program. On Windows it's signed with the rest, and `installer/hooks.nsh` closes PeetMail and then stops it before its file is replaced. The installer checks run it with `--check`, which needs no phone or network. What it's built with is pinned in the `Containerfile`. Signal's library is cached by `libsignal.commit`; a new one takes a quarter of an hour.

**Through a chat bridge** the program runs on the user's server instead, for all their PCs, and its lines arrive by way of the sync server: [CHAT-BRIDGE.md](CHAT-BRIDGE.md).

**What they say to each other** is `message.go` on one side and `wire.rs` on the other: change them together, and `protocol`/`PROTOCOL` when an older one wouldn't understand. The program turns Signal's protobufs, live or from the history, into one shape; everything about storing and showing them is PeetMail's. It ends when its stdin closes, so it can't outlive PeetMail.

**Everything comes once.** The program tells Signal that a message arrived only after PeetMail has answered that it's committed to `chat.db` (`tell` in `pipe.go`, `Line::settle`). While PeetMail can't store it, it's told again and everything behind it waits. What the user writes on their phone counts as received whatever the program says next, so there the waiting is all that protects it: `keep` never returns while it isn't stored, not even when PeetMail is gone. Something that makes the library panic is dropped (`safely`), or it would come back at every start with everything else stuck behind it. The history is kept by the program until PeetMail has it, chat by chat, so one cut short carries on; when something goes wrong it's tried twice more, and again at the next start.

**A message's name** is who sent it and when, `<milliseconds>.<uuid>`. Each edit has a time of its own, and what's done to the message after that goes by the newest; `versions` leads from any of them to the one it's stored under, and `sg_latest` gives the one to send. The history names an edited message by its last edit, and the program turns that around (`item` in `history.go`). What arrives before its message waits in `early` under the name it used, and moves along when an edit turns out to be that name (`version` in `db.rs`). A message is sent under the time it was queued, so trying again is the same message to whoever has it already.

**Disappearing messages** run from when they're read, or sent when they're mine. `messages.lasts` holds the seconds until `Store::expire` sees that the chat has been read past them. When the phone says when it was read, it counts from then, also if that's heard before the message is here. The chat's setting has a version, and an older one never replaces a newer. A group's setting is the group's own: what a message says only counts until that's known.

**Trust.** Only the sender's own edits and deletions count. Anybody in a group can send an administrator's deletion, so the program checks that they are one (`administers`). A changed safety number is accepted and mentioned in the chat, as in Signal's own apps.

**Ordinary use only**, as with WhatsApp: Signal has no official way in for other apps, and its terms don't mention them. Nothing goes out unless the user did something, apart from what any linked device sends by itself: "delivered" receipts, asking again for a message that couldn't be read, and new keys. No typing indicators. Read receipts wait until the user's own setting for them is known (`first` in `client.go`), and when one can't be sent the chat is still read here. Names of people and groups are looked up one a second, once per run; a group again when it has changed, at most once a minute. A number is looked up only when a chat with it is started. Unlinked or refused (at once when it's too old, else after ten minutes of being turned down), it stops until the user presses **Connect again**; a program that keeps crashing does too, after five tries.

**Keys.** The program's own file, `signal-<n>.db`, is encrypted whole, with its write-ahead log, because it holds the device's keys and messages PeetMail hasn't confirmed. The key is made by PeetMail, sealed as sign-ins are, kept in `chat.db` and handed over stdin.

**Logs.** The program writes only what a line is about and what went wrong; PeetMail puts that in the local log without ids and numbers (`scrubbed` in `link.rs`), and none of it leaves the PC.

**Tests.** `go test` in `signal-helper/` covers the translation, the pipe and the history. The app's tests use a stand-in for the program (`tests/harness/fake-signal.ts`, `PEETMAIL_SIGNAL_ADDR`). Never seen with the real Signal so far: a message from somebody else arriving, one that couldn't be read at first, a challenge, a group's change.

**Updating.** Signal drops old clients, so signalmeow has to be kept up to date: `go get go.mau.fi/mautrix-signal@latest`, and `libsignal.commit` has to be the one it's made for (its `pkg/libsignalgo/version.go`).

Left out: calls, stories, making or managing groups, sending anything but text and pictures, voting in polls, and view-once messages. Mute and archive are taken over from the phone when it's linked, and are separate after that. Unread is only here: Signal has no such thing between devices.

## Left out of Teams

Channels, calls, presence, profile photos, file upload (needs `Files.ReadWrite`), typing indicators (Graph has none), chats with people outside the organisation by address, and Android.
