# Chat bridge plan

WhatsApp allows four linked devices and Signal five. Each PeetMail install takes one of each, and both halves of a dual-boot PC count. A **bridge** is a small service on your own server that is the linked device for all of them. It passes messages to your PCs through the sync server, which can't read them.

Built so far: a bridge for Signal and WhatsApp, PCs that use it, and changing over to it. A PC can add older WhatsApp messages for the others. It has run on futura with the real Signal since 2 January 2027. How chat works otherwise: [CHAT.md](CHAT.md). The sync server: [SYNC.md](SYNC.md). For people using it: [user/chat-bridge.md](user/chat-bridge.md).

## Decisions

| Question | Decision |
|---|---|
| Who it's for | Someone running it for themselves. Never host it for others: whoever runs the bridge can read what goes through it. |
| Default | Off. Without a bridge, PCs link directly as they do now. |
| Where it runs | A container on futura, beside the sync server. The design doesn't depend on that (see [Moving it](#moving-it)). |
| Bridge and sync server | Two containers. The sync server faces the internet and only holds ciphertext. The bridge holds the keys and accepts no connections. |
| Stored messages | Encrypted by the bridge to a key only the PCs have. The bridge can't read back what it stored. |
| The bridge's own keys | Encrypted on disk. After a restart, the first PC that connects unlocks them, without asking. |
| Pictures | Stored on the sync server as they arrive, encrypted, so every PC has them quickly and for good. Other files are fetched when they're opened. |
| Older WhatsApp history | Uploaded once by the PC that has the most of it. |
| Order | Signal first, then WhatsApp. |
| Language | Rust. It starts `signal-helper` as the app does, and shares its encryption code with the app. |
| WhatsApp's library | In a program of its own (`bridge/whatsapp`), which the bridge runs as it runs `signal-helper`. If the library crashes, or takes too much memory, the bridge and Signal go on. |
| Ready-made Matrix bridges | No. They need a Matrix server and replace both integrations we have. |
| PCs taking turns with one link | No. It's the only way to keep a server from ever seeing a message, but the link's encryption state changes with every message. A crash, or two PCs at once, would leave it out of step and lose messages. |

## What it protects

A linked device has to decrypt messages to receive them. So a passphrase can protect what's stored, and a bridge that's switched off, but not one that's running.

| Someone has | They can |
|---|---|
| The sync server, its database or a backup | See when messages come and how big they are. Not what they say, who they're from or in which chat. They can delete or hold back messages, but not forge, change or repeat them, or show one PC something else than another without the PCs noticing. |
| A copy of the bridge's disk | Read nothing. It can't be unlocked elsewhere either, as only containers on the same network reach the address it needs. |
| That copy **and** the sync server | Everything in the next row: the server can pass on the copy's request to be unlocked, and a PC answers without asking. |
| Root, or Docker access, on futura while the bridge runs | Read new messages and send as you. On WhatsApp, also ask the phone for older ones. Not the stored history. |
| One of your PCs | Read its chats, as today: `chat.db` isn't encrypted. They also have the keys to the whole history. |

**Accepted for now:** futura also runs public apps and coding agents, so the row about root covers anything there that has Docker access. A VM of its own would narrow that.

**If a PC is lost:** sign it out under Settings → Sync, then replace the chat keys (see [Keys](#keys)).

**If the bridge is broken into, or its disk copied:** unlink it on the phone. That cuts it off from WhatsApp and Signal at once, whatever state the server is in. Then pair a new one. That closes the old one's logs, and no PC that has heard of it believes anything the old one signs after that.

## Shape

```
WhatsApp / Signal
      │  end-to-end encrypted, as with any linked device
   bridge            (container, no open ports)
      │  records encrypted for the PCs, over the internal network
  sync server        (container, on the internet, sees ciphertext)
      │  HTTPS
   your PCs          (chat.db, as today)
```

- `bridge/`: the service, a Rust crate of its own. It isn't part of the app and doesn't use Tauri. `bridge.rs` is the one task that changes anything, `service.rs` what it makes of the helper's words, `disk.rs` what it remembers.
- `bridge/whatsapp/`: WhatsApp's library, and what happens there in words of our own (`say.rs`). The app has it in it, for PCs that link directly; the bridge runs it as a program (`main.rs`) that's spoken to like `signal-helper`.
- `bridge/protocol/`: a library with the record types and the encryption, used by `bridge/` and `src-tauri/` as a path dependency. It doesn't know the services' messages: the bridge passes on a helper's lines as they are and looks at a few fields, so something new gets through a bridge that doesn't know it.
- `server/`: new tables and calls (below).
- `src-tauri/src/chat/bridge/`: pairing, reading the log and sending commands (`engine.rs`), the other end of a session's line (`line.rs`), and what `chat.db` keeps of it all (`db.rs`).

### What changes in the app

Little, for Signal. `Session` in `signal/link.rs` reads and writes lines of JSON and doesn't mind what's at the other end: normally `signal-helper`, in tests a TCP connection (`ends`). A bridged account (`links.bridge`) gets a third kind of end, which:

- gives the session each record of the log as a line, with the record's number as its `tell`
- moves its place in the log forward when the session answers `ack`, and tells it again on `nack`
- turns `send`, `edit`, `react`, `delete`, `read`, `lookUp`, `download` and `unlink` into commands to the bridge
- never says `hello`, so the session doesn't ask it to open a file, and says how the bridge is with a `bridge` event of its own

For WhatsApp, a PC that's linked itself has its library tell the session what happens (`Host` in `bridge/whatsapp/src/device.rs`), and a bridged one reads the same events from such a line (`Session::listen` in `whatsapp/link.rs`). What goes out takes the same two ways (`wire.rs`). What the services do differently as seen from the log is in `bridge/service.rs`, in the app and in the bridge.

Storing, showing, searching and notifying stay as they are. Hearing something twice is already harmless (`a_message_told_twice_is_there_once`), so a PC that stops between storing a record and noting its place just reads it again.

## Keys

Encryption is HPKE (RFC 9180: X25519, HKDF-SHA256, AES-256-GCM) and signatures are Ed25519. `ring` can't keep an X25519 key, so this needs the `hpke` crate.

The PCs and the bridge have a **set** of keys between them. Each side makes its own half, and a set is only ever replaced whole.

| Key | Who has the private half | For |
|---|---|---|
| Log key | PCs | Everything the bridge writes or says is encrypted to it |
| Command key | PCs | Signs commands and removals |
| Unlock key (symmetric) | PCs; the bridge only in memory | Encrypts what the bridge keeps on disk |
| Record key | Bridge, encrypted on disk | Signs what the bridge writes and says |
| Boot key | Bridge, **not** encrypted | Shows which bridge is asking to be unlocked |
| Session key | Bridge, only in memory | PCs encrypt commands to it. The bridge makes another at each start, so what was sent before can't be read or played again by whoever gets at the bridge later. |

**The chat keys** are every set there has been: the PCs' halves, and the bridge's public keys. They're encrypted with a key from the sync account's master key and stored on the sync server. So a new PC needs only the passphrase it already asks for, and the passphrase never goes near the bridge.

**Nothing in them is ever thrown away,** and any two copies can be merged, in any order, with the same result. So it doesn't matter which PC makes keys when, or that the server comes up with an old copy after a restore. A PC that meets a key it doesn't know gets the server's copy, merges it with its own, and uploads the result if that's different. New keys are uploaded before the bridge hears of them, so it never encrypts to a key that could still get lost.

**Making a set** always goes the same way. A PC makes its half and a **code**: its public keys and a secret. The bridge answers with its own public keys and a MAC that only somebody with that secret can make (`hello`), so the server can't put other keys in their place.

- **Pairing:** the user carries the code to the bridge, when it's new or has lost its disk.
- **Replacing,** after losing a PC (**Settings → Chat bridge → Replace the keys**, `replace` in `engine.rs`): the code goes along in a command, signed with the old command key. Every PC that finds keys the bridge hasn't heard of gives it those when it's there (`keep_handing_over`), so the one that made them can be switched off. It can stop after any step without locking anybody out, and can be done again before the bridge has heard of the last one. Afterwards the old keys open nothing new: not with a lost PC, not with an old copy of the bridge's disk, and not with both.

**Which set counts** is for the PCs to work out, and never for a bridge to say. Each set is made for one pairing, and comes after the ones made before it.

- The set in use is the latest of the latest pairing. An older one is dead, also if nobody ever used it: a lost PC may know it.
- Whoever makes other keys cancels the pairing codes that are still waiting. Whoever knew the keys there were when a code was made knows the code too. That's final, also if a PC that hadn't heard went along with one.
- A bridge that's in use is only ever replaced by another that's paired later. Keys that a PC makes for the one before, not having heard of it, don't count.
- A PC gets and merges the server's copy before it makes keys, and checks that they still count after uploading them (`stands`). If another PC made some at the same moment, it makes them again.

What replacing doesn't do:

- A PC that's still signed in to sync gets the new keys as well. So it's signed out first, and Settings says so in both places.
- It can sign in to sync again with a mail account it's still signed in to, and it has the master key. So that sign-in has to be ended first, at Microsoft or Google. Only replacing the master key would make this needless.
- A lost PC may have kept what it already had.
- It has the master key too, and could open the new chat keys if it ever got hold of them. SYNC.md plans a button to replace that. It isn't built, and this needs it.
- Until the bridge has heard of the new keys, the lost PC can give commands as well as you can, if it can still reach the server. It could even replace the keys first. Then the bridge has to be paired again.
- A server that's against you **and** somebody with a lost PC can use a pairing code that was waiting when it was lost, if the server also hides that code from the PC where you replace the keys. So cancel a code you don't use, or use it at once.
- **A new PC has only the server's word** for which keys are the latest. A server that's against you could give it a copy from before you replaced a bridge, and it would talk to the old one. Nothing in here can prevent that, so each PC shows a few characters that say which set it goes by (`fingerprint`). They should be the same on all of them.

### Pairing

1. In PeetMail: **Settings → Chat → Add a bridge**. The PC creates the bridge on the sync server, gets a token for it, and shows the code, which has the token in it.
2. The code goes into the container's `PAIRING_CODE`, and the container is started.
3. The bridge makes its half and says `hello`, and that it's locked. The PC checks it and sends the unlock key, as below. The bridge saves its keys.
4. The bridge says how it is, which shows the PCs that it's there. From then on the code is worthless, and can stay in the container's settings.
5. If there was a bridge before, every PC closes its logs where it had read them to, as soon as it hears of the new one, and the furthest counts (`should_close`). Nothing that bridge adds after that is believed. The PC that shows the code reads every log to the end before it does. What the old one still gets until the new one is there is read as well, by whichever PC comes first: by then its container has been signed out. If somebody may have broken into it, the user says so, and its logs are closed at once.
6. **Link Signal** then works as now. The QR code comes from the bridge over the same encrypted line.

Until step 3 is done the bridge has nothing on disk. If it's stopped, it starts over with the same code. So the code's token has to keep working until the bridge has saved another and used it: it asks for that once it's unlocked.

### Unlocking

1. A bridge that starts makes its session key and says that it's locked, signed with the boot key.
2. A PC that hears this checks that it's the bridge of the latest set, and sends the unlock key, encrypted to the session key.
3. The bridge opens its file and connects.

If no PC is running, the bridge waits. WhatsApp and Signal hold messages meanwhile.

This happens without asking, because futura restarts the container on every deploy, and a question you always answer yes to protects nothing. What stops a thief with a copy of the disk is that the bridge's calls are only answered on a port that isn't on the internet. It's the sync server that sees to that, so it's no help against somebody who has both. PeetMail shows when the bridge last started and which PC unlocked it.

What it says while it's locked has its version, and what unlocks it never changes. So an app that's newer can still unlock it, and say that it needs updating.

Everything the bridge has to remember for this is in one file, replaced in one go.

## The log

Each linked account has a log: numbered records that only the bridge adds to. (One uploaded from a PC is a log of its own: [Older WhatsApp history](#older-whatsapp-history).)

- **A record** is `{at, event}` and the hash of the record before it, encrypted to the log key and signed, with the log's id and its number included in the signature. The server can't change, swap or renumber one. And it can't show one PC something else than another: the next record follows on only one of them.
- **A log belongs to one key.** Its id is made by who writes it, and says which key that is. When the keys are replaced, every account gets a new log, which begins with where the last one ended (`begin`). Nothing after that end is believed any more. A bridge can only end its own logs, and what it said about that counts for nothing once another has been paired.
- **A `service` event** is what `signal-helper` says today (`message`, `past`, `read`, `removed`, `cleared`, `people`, `group`, `same`, `newKeys`, `unreadable`), unchanged. WhatsApp's are in `say.rs`, with its messages in them as they are (protobuf in base64): later versions of PeetMail may make more of them. They stay in people's logs for years, so they may be added to and never changed. A test has one of each.
- **One message per record**, also from the phone's history. The bridge splits a `past` part: a record for each message, marked `more`, and a last one with what goes for all of them. PCs put them together again before storing them. Otherwise one deleted message would mean rewriting a record with 200.
- **Each log begins** with `begin`, and then what the helper said when the phone was linked (`linked`), so that a PC that wasn't there knows whose it is.
- **What doesn't fit** in a record (256 KB) goes in a file, and the record says where that is (`big`). Anybody can send you a message that long, and a list of all your contacts can be longer. Without this, one such message would hold up everything behind it.
- **Numbers have no gaps.** A PC that finds one knows something was held back or lost, and says so. The bridge's status says how far each log goes, so the server can't leave off the end either.
- **Repeats are left out.** `signal-helper` looks people and groups up again after every start, so the bridge remembers what it last said about each. WhatsApp's only says so when something changes. So when the server turns out to have lost some of a WhatsApp log, the bridge writes what it remembers once more.

**What WhatsApp doesn't wait for** is kept as well. It only waits with messages and the phone's history. That a chat was read, cleared or deleted on the phone, or that a contact changed, it says once. The program writes that to its own file first (`peetmail_later`), and takes it out once the bridge has it. So a sync server that's down, or a restart, loses none of it.

**Nothing is confirmed early.** The bridge answers `ack` to the helper only once the sync server has committed the record. If it can't, Signal keeps the message. So what CHAT.md says under "Everything comes once" holds all the way to the log.

**Written once.** The bridge saves a record, encrypted as it is, before sending it, and sends exactly that until the server has it. It never writes another with the same number: a server that said it had failed could show one to one PC and the other to the next. After a crash the message may come again under a new number, which is harmless.

**The hello goes with it.** The server keeps the bridge's `hello` with each log. If the bridge loses its disk before any PC has heard it, that's how they can still tell that its records are genuine.

### What your other PCs did

Services don't tell a linked device what it did itself. So the bridge adds a record for every command it carried out: a message from me, an edit, a reaction, a deletion, a chat read. For WhatsApp, which the bridge can't read, its program says in its answer how another device would have heard of it (`Got::event`). The PC that asked hears it as well, under the same name it stored it with, and nothing changes there.

### Pictures

Signal drops files after about 45 days, and a PC that's added later would never see older ones. So the bridge stores pictures itself. It also makes them quicker: PCs get them from the sync server, without asking the bridge.

- The message's record goes first, and the bridge fetches its pictures after that. A slow or missing picture never holds up a message.
- Each picture is encrypted with a random key of its own and stored as a file. Then a `picture` record says which message it belongs to, where it is and what its key is.
- What's still to be fetched is on a list in the bridge's encrypted state, so a restart doesn't forget any. It tries a few times over a day and then gives up, and PCs show what they show now for a picture that's gone.
- Pictures from the phone's history are fetched as well, newest first and one at a time.
- On WhatsApp, five seconds apart: as fast as somebody looks through them.
- Only pictures and stickers of up to 16 MB. Videos, voice messages and other files still come through the bridge when they're opened.
- Until a picture is stored, a PC that wants to show it asks the bridge, as for other files.
- Where it goes is saved before it's sent, so that trying again doesn't leave another copy behind.

### Gone means gone

A message that's deleted or has disappeared must not stay on the server.

- PCs remember which records a message came in, its edits and reactions included (`bridge_records` in `chat.db`). The first PC that drops the message has the server remove them and its pictures (`gone_records`). Deleting an account's messages from one PC isn't dropping them.
- **WhatsApp's messages go by chat and sender as well** (`Named::In`). Whoever writes one makes up its id. If they use one they've seen, in another chat or in the same group, and delete theirs or let it disappear, the other stays.
- **Only on evidence** (`gone`): the message disappeared or was deleted or cleared, here or before it got here. That it isn't here says nothing. This PC may not have understood it, or lost it on the way, and the server has the only whole copy.
- What comes later about a message that's gone, such as its picture, goes as well.
- In the record's place comes a proof, signed with the command key, that a PC removed it. It has the record's hash, so the server can't use it for another, and the record after it can still be checked. A key from before the log has no say in it.
- A proof can turn out not to count: two PCs made keys at once, and one's were void. The PCs say so and read on (`skip_removed`), or one such proof would keep them from everything after it.
- A picture's name stays on the server when it's removed, so that the bridge sending it again doesn't bring it back.
- The record saying that it was deleted stays, for PCs that were off. It names the message but holds none of it.
- The server overwrites it, so it leaves the database's files too.

Two limits, which the help has to mention. A disappearing message stays on the server, encrypted, until a PC runs after its time is up. And backups of the server keep what was in them.

## Commands

A PC encrypts a command to the bridge's session key, signs it and posts it. The server passes it to the bridge over the live stream, and the answer back. It stores neither.

- **Not too late.** The app tells the user something failed after two minutes, and then it mustn't still go out. Every command says until when it holds, and the bridge drops it after that. That's in milliseconds since the bridge started, which comes with everything it says. So nobody's clock has to be right.
- **Not twice.** The bridge remembers the commands it has had until they're over, so the server can't play one again. After a restart they were for another session key. Trying again is safe, as today: a message keeps the time (Signal) or id (WhatsApp) it was queued under, and the people it goes to get it once.
- **What the bridge says** has a number that goes up, so nothing old passes for new. A PC that has just connected, or connected again, asks with a random word, and believes nothing before the answer with that in it.

- **When the bridge isn't connected,** messages wait in the app's outbox with the error it shows now.
- **One file at a time** is fetched: each is in memory a few times over. So none over 105 MB, also from WhatsApp, which has bigger ones.
- **Time left** goes along to the helper (`within`), which gives up by then.

**Pictures to send** don't fit in a command. The PC puts them on the server as files, and the command says where.

**Files** that aren't stored go through the server as encrypted pieces of up to 3 MB (its limit is 4 MB a request), each with a random key that's in the command or its answer. They're deleted once fetched, or after an hour. To open one, a PC asks the bridge, which gets it from the service. A file that no longer has can't be had, as today.

## Sync server

Off unless `BRIDGE_PORT` is set. `/v1/health` then lists the feature `"bridge"`. What it does is in `server/src/lib/server/bridging.ts`, and there's an example of every request and answer in `server/protocol-fixtures/examples.json`.

```
devices   + bridge_id, next_token_hash                            bridge_id: the bridge a container is, or null for a PC
bridges   (id, user_id, keys, version, created_at)                keys: the chat keys, encrypted
logs      (n, id, user_id, bridge_id, writer, device_id, hello, head, created_at)      UNIQUE (user_id, id)
records   (log, seq, removed, blob, created_at)                   PRIMARY KEY (log, seq)
files     (n, id, user_id, log, expires_at, gone, created_at)     log for stored pictures, expires_at for the rest
pieces    (file, n, data)                                         PRIMARY KEY (file, n)
```

For PCs, on the public port:

| Call | Does |
|---|---|
| `POST /v1/bridges` | Creates a bridge: its id, and a device and token for the container |
| `GET /v1/bridges` | The bridges, with the encrypted chat keys, and which of their containers are connected |
| `POST /v1/bridges/:id/containers` | A token for another container, to pair the bridge again. The one before goes on until a PC signs it out (`DELETE /v1/devices/:id`) |
| `PUT /v1/bridges/:id/keys` | Stores the encrypted chat keys, if they were made from the version that's there |
| `DELETE /v1/bridges/:id` | Removes it with its logs, which nobody could read without its keys. To keep the history, sign out its container instead |
| `GET /v1/logs` | The logs: id, bridge, writer, hello and how far each goes |
| `GET /v1/logs/:id?since=<seq>&limit=<n>` | Records after `since`, oldest first, about 3 MB at most |
| `PUT /v1/logs/:id` | Adds to a log of a PC's own, for older history |
| `POST /v1/logs/:id/remove` | Puts the proofs that up to 1000 records were removed in their place, and deletes the files that go with them |
| `POST /v1/bridges/:id/say` | Passes something on to the bridge. `503 bridge_away` if it isn't connected |
| `PUT`, `GET /v1/files/:id/:n`, `DELETE /v1/files/:id` | Files: stored pictures (`?log=`), and others on their way |

For the bridge, only on `BRIDGE_PORT`:

| Call | Does |
|---|---|
| `POST /v1/bridge/token` | Gets another token. The one it used goes on working until the other is used |
| `GET /v1/bridge/logs` | How far the server has each of its logs |
| `PUT /v1/bridge/logs/:id` | Adds records from a given number on, and starts the log with the first. Sending the same ones again is fine, also when they've been removed since. `409 behind` says how far the server has it; with `gap` the bridge goes on after what's lost |
| `POST /v1/bridge/say` | Passes something on to one PC, or all |
| `GET /v1/bridge/live` | Its live stream |
| `PUT`, `GET /v1/bridge/files/:id/:n`, `DELETE /v1/bridge/files/:id` | Files |

- **The bridge's port is a server of its own** (`bridge-port.ts`) inside the same process. Its calls aren't routes of the public one, so no setting or proxy can put them on the internet by mistake.
- **A bridge's token** works for those calls and nothing else. A test tries it on every public route.
- **A log belongs to the container that began it.** One that was replaced can't add to the log of the one after it.
- **On the disk before it's confirmed:** `synchronous = FULL`. Signal forgets a message once the bridge has said that it's safe.
- **PCs' live stream** gets `log`, `keys` (another PC changed them), `bridges` (one was added or removed), `bridge` (a container came or went) and `say`. None of these are kept for a PC that missed them: a history of thousands of records would push out what it has to hear about Teams. So on every connection a PC looks at how far the logs go and asks the bridge how it is.
- **Removed is gone.** `secure_delete` overwrites what's deleted in the database file, and the server then empties the WAL, where it would otherwise stay for a while.
- There's no limit on the number of records, unlike settings (10,000). A record is at most 256 KB and a request 4 MB.

## Running it on futura

A second service next to the sync server in Dokploy: a Compose one, from [bridge/compose.yaml](../bridge/compose.yaml) in this repository, which builds `bridge/Dockerfile` with both helpers in it. Its environment:

```
SERVER=http://<the sync server's appName>:3001     # its BRIDGE_PORT
NETWORK=dokploy-network
PAIRING_CODE=…
```

- The sync server gets `BRIDGE_PORT=3001`, and nothing else changes for it.
- Every app on futura is in `dokploy-network`, so each can reach 3001. The token is what keeps them out. A network for just the two wouldn't change that much, as the port is open on every network the sync server is in.
- futura's nightly backup takes in all Docker volumes. Leave `peetmail-bridge` out of it.

No `ports`, and no domain for 3001. That connection is plain HTTP, but everything that matters in it is encrypted or signed, and it stays on the machine.

- **Never restore the bridge's volume from a backup,** and leave it out of them. An old copy of a link's encryption state is out of step with the other side: messages can't be read, and keys get used twice. The same goes for taking the whole VM back to a checkpoint. If it happens or the volume is lost, unlink the bridge on the phone, pair it again and link again. The history is safe in the log.
- **Back up the sync server** as now. If an older copy is put back, the bridge finds it behind its own number, adds a signed record saying which are missing, and carries on. If the log's `begin` is among them, it writes that again, as that's how PCs know where the one before ended. PCs that had them keep them. An older copy of the chat keys does no harm either, as the PCs merge theirs.
- **Keep it up to date.** Signal and WhatsApp turn old clients away, so a new `signal-helper` or a new WhatsApp library means a new bridge image, for the one place instead of every PC. A bridge that speaks another protocol version than the app says so, and the app says which of the two to update.
- **Logs:** what happened and what went wrong, without names, numbers, ids or text (`log.rs`).
- **Noticing trouble.** When the bridge is down, chat is down everywhere. The chat window says whether it's away, unlinked or refused, Settings says more, and PeetMail notifies after a day without it. Left for long enough, the link itself goes: after 30 days on WhatsApp, 45 on Signal.
- **When the sync server can't store anything,** a full disk for one, nothing is confirmed to Signal. The bridge tries on, still says how it is, and the chat window says why nothing arrives.
- **The phone's history** is tried three times by `signal-helper`, and by the bridge again every hour after that. WhatsApp's comes in parts, each announced once. The program keeps the announcements until their parts are in, and tries what's missing whenever it connects and every hour.
- **Temporary files** of the helper are in `/data/tmp`, and go with each run. The phone's history is one, still encrypted, and can be gigabytes. A container's `/tmp` is memory.
- **An older copy of its volume** shows when the server has more of a log than the bridge wrote. Then it stops that account and says so, and goes on in a new log once the phone is linked again.

- **What the program for WhatsApp keeps** is one file, encrypted whole (SQLCipher) with a key from the bridge: the library's own secrets, messages on their way, and numbers. Built without that it only talks to the tests' stand-in, and the image's build checks that it has it (`--check`).
- **A group's name** is asked for by every PC that doesn't know it. The program asks WhatsApp once.
- **WhatsApp that says no** (restricted, too much, refused, replaced) stops it, over restarts too, until the user presses **Connect again** on a PC. The reason goes to the PCs as the program gave it (`Kept::why`). The program closes the connection itself and writes that down, as the bridge may not get to it while the sync server is down.

The bridge keeps to the rules in CHAT.md about only doing what a person would: nothing goes out that the user didn't do, no presence, no typing, and no reconnecting after being refused. It's connected all day where a PC isn't. Whether that makes WhatsApp more or less suspicious isn't known. It connects from home like the PCs there do, and replaces several links with one.

### Moving it

It needs its volume and a way to reach `BRIDGE_PORT`. On another machine that means the tailnet, never the internet. Stop the old one first: two copies of one link break it.

## Changing over

A PC that's linked already has messages the bridge may never get, so nothing is thrown away.

A PC that's linked itself leaves the bridge's log for that phone alone, until the user chooses **Use your chat bridge** there (`take_over` in `engine.rs`):

1. If the bridge doesn't have that phone yet, it's linked first. That needs one free place. It doesn't matter which PC does it.
2. The PC unlinks itself, and reads the log into the chats it has, under the same account key (`signal:…`), where messages with the same name become one.
3. What only that PC had stays on that PC.

**Nothing gets lost on the way.** What was sent before the bridge was linked is only for the PC. So it lets go of the phone only when the service has said that nothing is waiting for it any more (`caughtUp`), the phone's history is in, the bridge is connected, and its log can be read. If the service turns down the unlinking, nothing changes. (WhatsApp's library is done after it has asked, whatever the answer. So then the PC connects anew, with the same session.) (Signal's takes a connection that drops just then for a yes. Nothing is lost by that, but the phone may go on listing the PC.) If it did it all the same, or PeetMail is stopped right after it, the PC hears that it's unlinked, then or at the next start, and goes on through the bridge (`stop` in `signal/link.rs`). Messages that disappeared on this PC don't come back from the bridge's log: they're in `gone`, which is kept from when the bridge has that phone.

Unlinking a PC by hand and keeping its messages does the same, without those checks. WhatsApp only has four places, so that's how to make room for the bridge if they're all taken: a PC that was unlinked goes on through the bridge once that has the phone.

### Older WhatsApp history

WhatsApp's phone sends only recent months when a device is linked, so a PC that's been linked for long knows more than the bridge. Once it uses the bridge, the chat window offers to **add this PC's older messages** for the others. So does **Settings → Chat bridge**, also for a few. It's best done on the PC with the most history. Another one then only has to add what that didn't have. (`bridge/engine/older.rs`, `whatsapp/older.rs`.)

- **What's missing** is whatever is in no log this PC has read (`bridge_records`). So nothing has to be compared with the bridge, and an upload that was cut off goes on by itself. The PC reads every log to its end first: then it knows what was deleted since. Messages of the last hour don't count, as they may still be on their way through the log. And it only looks once the phone's history has been quiet for ten minutes, so it doesn't offer what the bridge is still getting.
- **It writes a log of its own,** signed with the command key. First who is who (`people`), then a `past` event for each message, with its reactions, as the phone would have had it. Then the pictures it still has, also of messages that the bridge has without one. Last the groups.
- **Nobody reads it before it's finished.** The PC notes in the chat keys where it ends (`close`). Nothing after that is believed, so a lost PC can't make up history. **Stop** finishes it where it is. So do new chat keys: the rest goes in another log, with those.
- **What was sent is saved first,** as the bridge does it. A record can only be removed once the server is known to have it: a message that's deleted here in the meantime is removed right after. If the server was put back to an older copy, then or years later, the PC notices that it has less of its logs than it should, and adds them anew in another.
- **Other PCs** read such a log beside the bridge's, so nothing that's new waits for it. It goes straight into `chat.db`. Nothing in it is announced, marks a chat as unread, or brings one back from Done. And names and addresses that are known already stay, as those are newer. What was deleted there stays away, and is removed from the server.
- **Not in it:** messages deleted for everyone, what happened in groups (who came and left), and files other than pictures. Those still come from WhatsApp, if it has them.

The bridge never sees any of this, and the sync server needed nothing new for it.

**Stop using the bridge** goes the other way: link the PC again, and its chats carry on.

## Stages

Each ships on its own and leaves `pnpm verify` green.

| Stage | What |
|---|---|
| 1 (done) | `bridge/protocol`: encryption, records, commands, pairing, unlocking and replacing keys, tested without a network |
| 2 (done) | Sync server: tables, calls, `BRIDGE_PORT` |
| 3 (done) | The bridge with Signal, and the app reading from it: pairing, linking, messages, sending, pictures and files, removal. Its Docker image. Help pages and a changelog line |
| 4 (done) | Changing over an account that's already linked, and replacing the chat keys. Then **a few weeks of real use** before going on |
| 5a (done) | WhatsApp: linking, messages, pictures, files and changing over |
| 5b (built) | A PC adds its older WhatsApp messages for the others |
| 6 | Done, snooze and mute the same on every PC |
| Later | Chat on Android |

**Stage 6** isn't for the log, which only the bridge writes. One synced setting per chat fits, last change wins, if the limit of 10,000 settings is kept in mind.

## Tests

`bridge/protocol/tests/v1.json` holds something of every kind as version 1 wrote it, and has to open for as long as there are logs. Never write it anew.

- **Encryption:** every kind of tampering by the server is caught (changed, swapped, renumbered, left out, repeated, forked, from another log). What a lost PC and an old disk can still do. And several PCs and a bridge doing everything at random, with crashes, lost messages, wrong clocks and a server that puts back old copies: in the end nobody may be locked out, every record has to be readable, and somebody with a lost PC's keys and the server must get nowhere.
- **Server:** two PCs, a bridge and somebody else's, through the real handlers and the bridge's real port. What everybody may write, what's left of a removed record in the database's files, and a bridge's token on every public route.
- **Bridge** (`bridge/tests/`), the real one against the real sync server, with a stand-in for the helpers: no `ack` before the server has the record. Killed in the middle of receiving, it loses nothing. A command is done once, and not when it's too old. Other keys, a server put back to an older copy, pictures, files and messages too long for a record.
- **E2E** (`tests/e2e/chat-bridge.spec.ts`), two PCs, the real server and the real bridge with the fake phone:
  - a message reaches both, once
  - one sent, edited, reacted to, deleted or read on A shows on B
  - a PC that joins later gets the whole history, with pictures Signal no longer has
  - a restarted bridge is unlocked and carries on
  - a deleted message's records are removed from the server
  - changing over keeps what was there, and waits until nothing can get lost
  - after losing a PC: other keys, also when the bridge is off at first, and a PC that joins later reads everything
- **E2E for WhatsApp** (`tests/e2e/chat-bridge-whatsapp.spec.ts`): the same, with the real program and a stand-in for WhatsApp behind it. And being restricted, over a restart. And a phone that had no place left.
- **Older messages** (the same file): a PC with 700 from before adds them, the server restarts while it does, an older copy of it is put back after that, and a PC that joins later has them all, read and under Done, with a picture WhatsApp no longer has. One that's taken back then goes from that log as well.
- **The program for WhatsApp's file:** nothing in it can be read without the key, and not with another.
- **Canary:** no message text, name, number or chat id in the server's database, WAL or log, nor in the bridge's folder or log.

The E2E suite runs on Windows, so the bridge has to build there too, for tests only.

## To find out

- **How it does with a real history.** Made-up ones say: 100,000 messages take about 85 MB on the sync server, the bridge a minute or so to write, and a new PC 45 seconds to read and store (an unoptimised build, everything on one machine). Pictures take far more room, and may need a limit.
- **What the real Signal does** that the stand-in doesn't. The first phone's history was 13,400 records, and a new PC read them in half a minute. 25 older pictures weren't on Signal's servers any more.
