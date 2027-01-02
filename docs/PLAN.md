# PeetMail plan

A Superhuman-style mail and calendar client for Windows and Linux. Personal use, Microsoft 365 and Outlook.com first, Gmail later.

## Principles

1. **Fast.** No interaction waits on the network. Reads come from a local SQLite cache, writes are optimistic, and the next likely thread is already rendered.
2. **Minimal.** Every feature has to earn its place. When unsure, leave it out.
3. **Keyboard first.** Every action has a shortcut and shows up in the command palette. The mouse works but is never required.

## Decisions

| Decision | Choice | Why |
|---|---|---|
| Shell | Tauri 2 | Email bodies need a web engine anyway. Tauri gives WebView2 plus a Rust core, without the weight of Electron. |
| UI | SvelteKit SPA (adapter-static), Svelte 5 runes, Tailwind 4 | Fine-grained reactivity, small runtime, matches the usual stack. |
| Storage | SQLite via `rusqlite` in the Rust process | Sync, search and caching never cross IPC. Drizzle doesn't fit because the DB lives in Rust, not JS. |
| Providers | Microsoft Graph first, Gmail API second | M365 + Outlook.com are the daily drivers. |
| Auth | Entra public client, auth code + PKCE, loopback redirect | No client secret in the binary. Works for both work and personal accounts via the `common` authority. |
| Token storage | DPAPI-encrypted blob in SQLite | Credential Manager caps blobs at 2.5KB, and Microsoft refresh tokens can be bigger. |
| Message IDs | Graph immutable IDs (`Prefer: IdType="ImmutableId"`) | IDs survive folder moves, so archive and undo don't orphan cache rows. |
| Sync | Delta queries, polled every 60s | Graph push notifications need a public webhook. Delta polls cost one request per folder when nothing changed (custom folders: none, see Folders). |
| Platform | Windows, and Linux as an AppImage (see `docs/DISTRIBUTION.md`, Stage 7) | Tauri keeps macOS open later at low cost. |
| IPC types | Hand-written TS types in `src/lib/api.ts` | Command count is small. Revisit `tauri-specta` once it passes ~25 commands. |

## Architecture

```
┌──────────────── Svelte UI (WebView2) ─────────────────┐
│ keymap registry · views · virtual list · body LRU     │
│ sandboxed iframe for message bodies                   │
└──────────── invoke() commands + emitted events ───────┘
┌──────────────────── Rust core ────────────────────────┐
│ auth.rs     PKCE sign-in, token refresh               │
│ graph.rs    Graph HTTP client, 429/503 backoff        │
│ mail.rs     delta sync, body fetch                    │
│ db.rs       SQLite schema, queries, cache eviction    │
│ sanitize.rs ammonia HTML cleaning                     │
│ secure.rs   DPAPI                                     │
│ state.rs    app state, settings, token cache          │
└───────────────────────────────────────────────────────┘
```

Events from Rust to UI:
- `mail-changed {accountId, folderId}` after each committed sync page. The UI debounces it and reloads what it has loaded.
- `sync-status {state, message}` drives the footer indicator.

### Data model

- `accounts` holds provider, email and the encrypted token blob.
- `folders` holds the Graph folder id, a role (inbox, sentitems, ...; none for a custom folder) and the delta link.
- `messages` holds metadata only. Threads are `conversation_id` groups.
- `messages_fts` is the FTS5 search index, kept in step by triggers; body text is added when a body is fetched.
- `outbox` holds queued Graph mutations (see `outbox.rs`).
- `message_bodies` holds sanitized HTML, with `size` and `accessed_at` for LRU eviction.
- `settings` is key/value.

Migrations are numbered SQL files in `src-tauri/migrations`, applied in order and tracked in `PRAGMA user_version`.

### Cache limits

Both are in settings (`Ctrl+,`):
- **Mail window** (default 90 days). The initial delta request filters on `receivedDateTime ge <cutoff>`. After each sync, messages older than the cutoff are pruned. Widening the window clears delta links and resyncs. If Graph rejects the filter, sync falls back to filtering locally.
- **Body cache** (default 500 MB). Bodies are fetched on demand and prefetched around the cursor. After each insert, the least recently read bodies are evicted until the total fits.

Metadata for 90 days of a busy inbox is a few MB, so it isn't capped separately.

### Rendering email safely

Three layers:
1. `ammonia` strips scripts, event handlers and `javascript:` URLs, and keeps layout markup and inline styles.
2. The body renders in a sandboxed iframe whose own CSP is `script-src 'none'`, so no script inside it can run (`src/lib/mailFrame.ts`). The sandbox leaves out `allow-scripts` too, except on WebKitGTK (Linux), which otherwise ignores the parent's key and click listeners in the frame.
3. The srcdoc iframe inherits the app CSP. `img-src 'self' data:` blocks remote images and tracking pixels by default.

The parent page handles link clicks, opening them in the system browser, and forwards keydowns from the iframe so shortcuts keep working after you click into a message.

## Keyboard map

Implemented bindings are marked ✓; numbers are the phase that adds them. They follow Superhuman's defaults.

| Keys | Action | |
|---|---|---|
| `j` / `k`, `↓` / `↑` | Next / previous conversation | ✓ |
| `Enter` | Open conversation | ✓ |
| `Esc` | Back to list, close dialog | ✓ |
| `g g` / `G` | Top / bottom of list | ✓ |
| `g i` | Go to inbox | ✓ |
| `g e` / `g t` / `g a` / `g #` | Done / Sent / All mail / Trash (`e` in Done and `#` in Trash: back to the inbox) | ✓ |
| `Ctrl+R` | Sync now | ✓ |
| `Ctrl+,` | Settings | ✓ |
| `?` | Shortcut overlay | ✓ |
| `Ctrl+K` | Command palette | ✓ |
| `e` | Archive (mark done) | ✓ |
| `#` | Delete | ✓ |
| `u` | Toggle read | ✓ |
| `s` | Flag | ✓ |
| `h` | Snooze: presets (later today, this evening, tomorrow, weekend, next week) or a typed time | ✓ |
| `H` | Remind me if nobody replies: a conversation, by a preset or a typed time | ✓ |
| `g h` | Snoozed, a list view, with what's waiting for a reply (`Enter` read, `h` change time, `u` back now, `e`/`#` archive/delete; undo returns them to Snoozed) | ✓ |
| `r` / `a` / `f` | Reply / reply all / forward | ✓ |
| `c` | Compose | ✓ |
| `/` | Search | ✓ |
| `Tab` / `Shift+Tab` | Next / previous split | ✓ |
| `z` | Undo last action (also takes back a send during its undo window) | ✓ |
| `Ctrl+Shift+H` | Remind me if nobody replies to this message, in the composer | ✓ |
| `Ctrl+Shift+Enter` | Send later, in the composer ("tomorrow 9am", "mon", "in 2 hours", or a preset) | ✓ |
| `;name`, `Ctrl+;` | Insert a snippet, in the composer | ✓ |
| `Ctrl+Shift+S` | Remove or restore the signature, in the composer | ✓ |
| `Ctrl+Q` | Quit (closing the window keeps PeetMail in the tray) | ✓ |
| `e` / `#` | In an event's details: edit / delete (a recurring event asks: this occurrence `o` or the series `s`) | ✓ |
| `Tab` | In quick add: open the full event editor (guests, location, description) | ✓ |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | In quick add: next / previous calendar | ✓ |
| `g s` | Scheduled, a list view (`Enter` edit, `#` cancel) | ✓ |
| `i` | Load remote images in the open conversation | ✓ |
| `I` | Always load images from this sender, or stop | ✓ |
| `Ctrl+F` | Find in the conversation on screen (`Enter`/`F3` next, `Shift+Enter`/`Shift+F3` previous); in the list, search | ✓ |
| `.` / `,` | Next / previous message in the conversation; `r`/`a`/`f` answer the one you're on | ✓ |
| `o` / `O` | Open or fold the message / every message | ✓ |
| `M` | Mute or unmute the conversation | ✓ |
| `B` | Block or unblock the sender | ✓ |
| `Ctrl+U` | Mark everything in the view as read | ✓ |
| `q` | Show / hide quoted text in the open conversation | ✓ |
| `A` / `D` | Look at the attachments / save them all | ✓ |
| `Ctrl+P` | Print the open messages, or save them as PDF | ✓ |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Larger / smaller messages / their own size | ✓ |
| `W` | Open the message in Outlook or Gmail on the web | ✓ |
| `E` | A meeting with the people of the conversation | ✓ |
| `U` | Unsubscribe from the mailing list the conversation is from | ✓ |
| `\` | Show / hide the right pane (Recent Opens) | ✓ |
| `v` | Toggle the reading pane (list only, or list + preview) | ✓ |
| `g c` | Calendar (first day of the week set in Settings; ←/→ the next or previous, `t` today, Esc back) | ✓ |
| `d` / `w` / `m` | In the calendar: a day, a week, a month | ✓ |
| `/` | In the calendar: search events | ✓ |
| `1` / `2` | Mail / Calendar (also the left sidebar) | ✓ |
| `3` | Chat (Teams, WhatsApp, Signal), in its own window, which has its own keys (`?` there) | ✓ |
| `Shift+C` | New event (quick add: "lunch with Sam fri 1pm @ Café") | ✓ |
| `0` | Toggle calendar side panel | ✓ |

Every binding lives in one registry (`src/lib/keys.svelte.ts`) with an id, label, group and `when` condition. The shortcut overlay reads from it today, and the command palette will too.

## Phases

### Phase 0: skeleton (done)

- [x] Tauri 2 + SvelteKit + Tailwind 4 scaffold, CSP configured
- [x] Entra sign-in with PKCE over loopback, DPAPI token storage, silent refresh
- [x] SQLite schema and migrations
- [x] Inbox delta sync with date window, removal handling, 410 resync, throttling backoff
- [x] Background sync every 60s, `Ctrl+R` to sync now
- [x] Virtualized conversation list with keyset pagination
- [x] Thread reader with sanitized bodies in a sandboxed iframe
- [x] Body prefetch around the cursor, JS-side LRU over the SQLite body cache
- [x] Keymap registry with sequences (`g i`), shortcut overlay
- [x] Configurable cache limits
- [ ] First real sign-in and sync against your mailbox (needs your Entra app, see below)

### Phase 1: the core loop (done)

- [x] Outbox: archive, delete, read/unread and flag apply to SQLite first and queue a Graph op. Triage ops wait 2s before sending, so a quick undo never touches the server. Undo (`z`) cancels queued ops or queues the inverse. Retries with backoff; permanent failures show a toast and a "failed" count.
- [x] Sync leaves messages with queued ops alone, so a stale delta can't revert a local change.
- [x] Opening a conversation marks it read. Archive or delete in the reader moves on to the next conversation.
- [x] Compose, reply, reply all, forward (`c` `r` `a` `f`, `Ctrl+Enter` sends). Plain text in, HTML out. Replies and forwards go through Graph's `reply`/`replyAll`/`forward` so the original is quoted and threaded. Contact suggestions from people you've exchanged mail with.
- [x] One query language for search and splits: `from:` `to:` `subject:` `is:unread|read|flagged|focused|other|invite` `has:attachment`, `-` to negate, free words as prefixes, `"quoted phrases"`.
- [x] Search (`/`): SQLite FTS5 over subject, people, preview, and body text once a body has been fetched. Covers all cached folders except Deleted Items.
- [x] Split inboxes: named queries, `Tab`/`Shift+Tab` to cycle, unread counts on tabs, editable in Settings. A built-in Inbox tab comes first and holds whatever no split claims; each message lands in exactly one tab (first matching split wins). Default split: Other (`is:other`).
- [x] Command palette (`Ctrl+K`) over the keymap registry.
- [x] Sent Items synced, so threads include your replies. Archive and Deleted Items synced too since the Folders work (below).
- [x] Load images (`i`): Rust fetches remote images (raster only, 5 MB cap) and inlines them as data URIs; the CSP stays strict.
- [x] Inline `cid:` images, attachment list, download to Downloads.

Deferred from Phase 1:
- [x] Server search for mail outside the cache window (see "Searching the server" under Tier 1).
- Syncing Drafts; a folder picker / move-to-folder.
- Markdown shortcuts in the composer.

### Phase 2: calendar

- Calendar sync via `/me/calendarView/delta`
- Day view side panel next to the inbox, plus a full calendar view (`g c`)
- RSVP to invites inline in the message
- Quick add in natural language ("lunch with Sam fri 1pm")

### Phase 3: polish

- [x] Snooze (`h`). The conversation moves to a hidden "PeetMail Snoozed" server folder (visible if the mailbox refuses hidden folders), so other clients stop showing it too. PeetMail wakes it on time (a 1s local check; on next start if it was closed): back to the inbox, newest message unread, sorted on top by its wake time (`messages.sort_at`) with a Reminder badge. Undoable.
- [x] Undo send (delay window, 10s by default, set in Settings), scheduled send. Both wait in the local outbox, so a scheduled message only goes out while PeetMail is running (or as soon as it next starts). Server-side deferred delivery (`PR_DEFERRED_SEND_TIME`) would send with the PC off, but needs the draft-then-send flow; revisit if that matters.
- [x] Snippets: made in Settings (name + text); in the composer type `;name` or press `Ctrl+;`, pick with ↑/↓, Enter inserts. Placeholders `{first_name}` `{name}` (first recipient; guessed from the address when there's no name) and `{my_first_name}` `{my_name}`. Stored in settings as JSON.
- [x] Multiple accounts in one unified view. Settings > Accounts adds (the browser sign-in asks which account) and signs out accounts. The inbox, split tabs and counts span every signed-in account's inbox (`Scope::Inboxes`); search spans all mail. With two or more accounts each row gets an account-coloured dot, the composer a From picker (replies and forwards go from the account the mail came to), and `account:` (alias `in:`) filters by account in search and splits. Conversations never merge across accounts. Calendar already showed every account's events.
- [x] Windows notifications, start with Windows, tray icon. Toasts for new unread inbox mail (focused only by default; all or off in Settings), only while PeetMail isn't the active window; more than three at once become one summary; snoozes coming back raise a reminder. A per-account watermark on the local row id means the first sync, a backlog and mail older than a day never notify. Tray icon (click opens; menu: Open, Sync now, Quit); closing the window hides to the tray (setting); `Ctrl+Q` quits. Start with Windows (HKCU Run key via tauri-plugin-autostart) launches hidden with `--minimized`. Single instance outside tests: a second launch shows the running window. Clicking a toast opens its conversation (`handoff.rs`).
- Gmail provider (in progress, branch `gmail`):
  - [x] Slice 1: Google sign-in (PKCE, loopback, optional client secret), Gmail sync (inbox + sent in the cache window, then the History API; a full resync when history has expired), labels mapped to folders (TRASH, our snooze label, INBOX, SENT, else archive; promotions/social/updates/forums are Other), bodies and attachments from the MIME tree (inline cid images, charsets), triage as label changes (archive, read, star, trash, snooze to a hidden `PeetMail/Snoozed` label, undo).
  - [x] Slice 2: send, reply, reply all, forward. PeetMail builds the RFC 2822 message (encoded headers, plain text + HTML, multipart/related for the quoted original's inline images, multipart/mixed for forwarded attachments); replies carry In-Reply-To/References and Gmail's threadId, forwards start a new thread; messages over 4 MB go through the upload endpoint. Undo send and scheduled send work as for Microsoft (same outbox).
  - [x] Slice 3: Google Calendar (primary calendar). Windowed first sync with singleEvents=true, then the nextSyncToken (410: full resync); recurring masters stored but not listed, instances shown. RSVP patches your attendee entry with sendUpdates=all; quick add creates events through the outbox; Gmail invitations get the RSVP card via the UID in their text/calendar part (looked up with iCalUID, cached per message in `message_invites`). Accounts that signed in before calendar access was requested get a "sign in again" message.

## Your own Entra or Google app

Release builds sign in with PeetMail's own apps. Registering your own (for local builds, which have none built in, or when an organisation blocks PeetMail's) is described for users in [docs/user/your-own-app.md](user/your-own-app.md), which the app also shows under Help.

## Risks and open questions

- **Delta and the date filter.** It's unverified whether Graph accepts a `receivedDateTime ge` filter on message delta for both M365 and Outlook.com accounts. If it returns 400, sync falls back to fetching everything and filtering locally, which is correct but slower on the first sync. Check the logs on first sync.
- **More than 5,000 messages in the mail window.** Graph lists at most 5,000 in a delta query with a date filter, without saying it left some out. A fresh listing of 4,500 or more is followed by an ordinary filtered listing of the folder, paged to the end (`list_rest`), before its delta link is saved. Migration 0023 has folders that may have been cut off listed again. Not verified against a real mailbox: that Graph's delta link then reports changes to messages beyond the 5,000.
- **WebView2 memory.** Expect roughly 100 to 150 MB. Watch it as features land, and keep the DOM small (the virtual list, collapsed messages).
- **Single DB mutex.** Fine while queries take microseconds. If sync writes ever cause visible UI stalls, split into a writer connection and a read pool.
- **Calendar scope.** Outlook-style calendars get feature-heavy fast. Hold the line on minimal.

## Event details and editing (after Phase 3)

- [x] Details popup: description (sanitized, in a sandboxed frame that never scrolls itself), repeat pattern in words, a banner on occurrences, calendar, location, join link (also found in the location or description: Teams, Zoom, Meet, Webex...), show-as, reminder, private, categories, organiser and guests grouped by answer (collapsed past 5), RSVP with this-occurrence/series scope. Join buttons on calendar blocks.
- [x] Editor (create and edit): title, calendar, all day, start/end (length kept when the start moves), location, guests with suggestions, show-as, reminder, private, rich-text description (Tiptap). Only changed fields are sent (Graph PATCH / Google PATCH with sendUpdates=all). Recurring events: edit this occurrence or the whole series (the master), shown in a banner. Guests can change only their show-as and reminder. Delete: your own event, cancel a meeting you organise (guests told, optional message), or remove an invitation from your calendar; occurrence or series.
- [x] Rooms (Microsoft 365): the location suggests the tenant's rooms (beta `/me/findRooms`, which needs only User.Read; v1.0 Places needs admin-consented Place.Read.All and is only a fallback). Picking one sets the location (`locationType: conferenceRoom` + its mailbox) and invites the room as a `resource` guest, which books it; choosing another swaps it, and typing over the location or removing the room chip un-books it. Personal accounts and Google calendars get no suggestions. Cached per account for 6 hours. Some tenants refuse findRooms with plain User.Read (403 Access is denied): the editor then offers to grant User.ReadBasic.All (user-consentable) by reconnecting the account, and if that's still refused, Place.Read.All (admin approval) for the Places API. Each account stores the scopes it signed in with (`TokenSet.scopes`), because Entra re-asks for them on every refresh and fails on any never granted. A refused lookup logs the token's `scp` claim.
- [x] Reconnect (Settings > Accounts, and the room prompt): signs a known account in again in place (login_hint, same-account check), keeping its mail and settings; also the way back for a signed-out account.
- [x] Repeat editor: presets from the start date (daily, weekdays, weekly, monthly on the nth/last weekday or the date, yearly) that follow it when it moves, or custom (every N days/weeks/months/years, weekdays, monthly mode), ending never / on a date / after N times. Editable when creating, on your own single events (which become series) and on whole series (stopping one warns that the other occurrences go); read-only on one occurrence and as a guest. A series is sent in local wall-clock time with its IANA zone (`Times.local_start`), so it keeps its time across daylight saving; single events stay in UTC.


## Folders (after Phase 3)

Views of the well-known folders, unified across accounts like the inbox (and filtered by the footer account toggles). Custom Outlook folders and Gmail labels open by name (`g l`, below).

| View | Keys | Holds |
|---|---|---|
| Inbox | `g i` | As now, with splits (splits only ever apply to the inbox) |
| Done | `g e` | Archive (Gmail: no INBOX/SENT/TRASH/SPAM label) |
| Sent | `g t` | Sent Items |
| Snoozed | `g h` | Snoozed, each row with its "back at" time |
| Scheduled | `g s` | Waiting sends (outbox rows, not cached messages); `Enter` edits in the composer, `#` cancels |
| All mail | `g a` | Every cached folder except Trash and Junk, Done and custom folders included |
| Trash | `g #` | Deleted Items |
| A folder | `g l` | One custom Outlook folder of one account |

Slices:

1. [x] **Sync Archive and Deleted Items** in the mail window. Microsoft: add both to `SYNCED_FOLDERS` (one more delta request per folder per account per minute when idle). Gmail: an initial `-in:inbox -in:sent -in:trash -in:spam after:` listing plus `TRASH`, and drop `only_known_archive` so History label changes fill Done in. Prune by the window like the inbox. First syncs after the update take longer (a busy archive is thousands of messages); notifications stay inbox-only, so none fire. Archive is optional on Microsoft (a 404 skips it); `wk:` placeholder folders from earlier local moves get their real id in place. Gmail accounts synced before this list archive and trash once (`gmail_all_folders:<id>`).
2. [x] **Scope by role.** `db::Mailbox` (inbox, done, sent, snoozed, all, trash) maps to a `Scope`: `Role(role)` over signed-in accounts, `Done` (archived conversations with nothing in the inbox or snoozed, so a reply arriving in a done conversation moves it back), `AllMail` (signed-in accounts, excluding Trash; search uses it too). `list_threads` takes `mailbox`; `get_thread` takes `withTrash` for the Trash view's reader.
3. [x] **UI.** `mail.mailbox` beside `mail.view`; the Rail gains Inbox, Done, Sent, Snoozed, Scheduled, All mail, Trash (icons, tooltips with keys, unread dot on Inbox); split tabs only in the Inbox, a folder title elsewhere; `g` bindings in the keymap registry. Triage follows the folder: in Done `e` is "not done" (back to the inbox, undoable); in Trash `#` restores to the inbox; in Sent and All mail `e`/`#` act on the conversation's inbox messages as now.
4. [x] **Snoozed and Scheduled become list views**, replacing their dialogs (`h` change time and `u` back now keep working in Snoozed).
5. [x] Fake Graph/Gmail serve an archive and trash; E2E for each view and its triage; help page shortcut table; changelog.

### Custom Outlook folders

Rows of `folders` without a role (migration 0021). `mail_folders.rs` finds them after the well-known folders have synced.

- **Finding them.** Graph lists one level at a time, so the tree is walked with one `$batch` per level (`mailFolders/delta` returns the tree flat, but its docs don't say whether it reports count changes, which the next point relies on). Drafts, Outbox, Conversation History and so on are told apart by well-known name, whatever the mailbox's language, and kept as rows with a role so they're only looked up when a new top-level folder appears. Left out: hidden folders, search folders, the snooze folder, and anything under Deleted Items or Junk (a deleted folder is a subfolder of Deleted Items).
- **Cost.** A folder's messages sync only when its total or unread count has changed since last time (`seen_total`, `seen_unread`), plus up to 10 folders a sync that haven't been for 15 minutes, for what counts don't show (a flag, one in and one out). A failed listing never counts as folders being gone.
- **Removals wait** (`removed_messages`) until every folder has synced, for all Microsoft mail: a message moved elsewhere keeps its row, so its body, its undo and its having been announced survive. One still unaccounted for may be in a folder that wasn't synced (its counts came out the same, or the sync failed partway), so Graph is asked where it is (`mail_folders::locate`) before it's dropped.
- **Where filed mail is.** Its folder, All mail and search; not Done. `e` and `h` take filed mail only in its own folder's view (`folderId` on the triage commands); `#` and `!` take the whole conversation. `l` (`move_threads`) moves all of it but Sent, and Trash or Junk unless picked there. Everything undoes to the folder each message came from.
- **Notifications** are off for filed mail (`notify_folders`), as in Outlook. On, they start from when PeetMail first saw the folder (`added_at`), so a first sync stays quiet.

## Roadmap candidates

Gaps found by reviewing the app against what people expect from a keyboard-first Superhuman/Outlook-style client (October 2026). None are committed to; each still has to earn its place (principle 2). Tiers are rough priority. Key suggestions follow Superhuman where the key is free; clashes with existing bindings are noted.

### Tier 1: blockers for daily use

Without these, people go back to Outlook or Gmail for routine tasks.

- [x] **Attachments when composing.** File picker (`ctrl+shift+a`, paperclip), drag and drop (the window's native drop handler is off so the page gets HTML5 drops), and paste (files only when the clipboard has no text, so Word/Excel copies stay text). Each file's bytes go to Rust as a raw IPC body (`add_draft_file`) into `draft_files` (migration 0011), and the draft keeps `attachments: [DraftFile]`; a scheduled send has the bytes even if the file moves. Files are dropped once the send goes or fails for good, when the composer is closed or replaced, and at startup if no waiting send refers to them. 25 MB in all (Gmail's and Outlook.com's limit). Forwards list the original's attachments; removing one records its name in `droppedAttachments`. Graph: a message with files goes as a draft (`/me/messages`, `createReply`/`createReplyAll`/`createForward`), forwarded attachments removed by name, files under 3 MB as `fileAttachment`s and larger ones through an upload session (3.125 MB chunks, no bearer token), then `/send`; a failure part-way deletes the draft. Messages without file changes keep the single call. Gmail: the files join the multipart/mixed part, dropped forwards left out.
- [x] **Bcc.** `Draft.bcc`; a field and button beside Cc, `ctrl+shift+b` (`compose.bcc`), with contact suggestions. Graph: `bccRecipients` on sendMail and in `message` for reply/replyAll/forward (forwards now carry Cc too, which they silently dropped). Gmail: a `Bcc:` header, which Gmail removes on delivery. A message may go to Bcc alone.
- **Drafts.**
  - [x] Step 1, local: the composer saves itself as you type (debounced 800ms) into `drafts` (migration 0012; the composer's state as JSON, `AUTOINCREMENT` ids so a late save can't land on a newer draft, a `seq` for last-edited order). Esc closes and keeps it (one press; the double-Esc discard is gone), and so does opening another composer (`MailStore.composer`'s setter puts the old one away); an empty one (nothing typed or attached; a reply's own To and subject don't count, `worthKeeping`) leaves nothing. Ctrl+Shift+D or the bin discards, with its files. Sending removes the draft in the same transaction as queueing the send, and no save may run once a send has started (`#sending`, and saves are serialized in `#draftOps`). A draft's files survive the startup purge. Drafts view (`g d`, rail): Enter reopens (a reply under its conversation if that's showing), # discards. Survives a crash (E2E kills the process).
  - [x] Step 2, synced with the server, last save wins (`draft_sync.rs`). A local save marks the draft `dirty` and queues one `Op::PushDraft` per draft (3s, read when it runs). Graph: created with `POST /me/messages`, or `createReply`/`createReplyAll`/`createForward` so Outlook threads it, then PATCHed; attachments matched by name (a forward keeps the originals Graph copied in, minus the ones taken out); version = `lastModifiedDateTime`. Gmail: `drafts.create`/`update` with the full MIME (threadId and In-Reply-To/References for replies; the upload endpoint over 4 MB); version = the draft's message id. Each sync lists the server's drafts (one request when nothing changed) and fetches only versions that moved on; a draft changed here keeps its edits, otherwise the server's copy replaces it, and one gone from the server goes here (unless it's being sent). Our own pushes come back with the version we stored, so they aren't re-imported. `drafts_lock` stops a pull racing a push's create; `transient_drafts` hides graph_send's in-passing drafts. Sending hides the draft row (`hidden`) instead of deleting it: undo send brings it back, a permanent failure returns it to Drafts, success deletes it and the server copy. Drafts started elsewhere (`imported`) are sent through their server copy (Graph `/send`, Gmail `drafts.send`), keeping their threading. Closing a draft unchanged doesn't save (so it can't overwrite a newer edit from elsewhere). Imported HTML goes through `sanitize::import_draft_html` (editor markup only; text-only `<div>`s become lines).
  - [x] Drafts in the Inbox, like Superhuman: new-message drafts are rows of the Inbox's own tab (not splits, search or other mailboxes), merged by time (`withDraftRows`; ones older than the loaded page wait for the next), marked Draft; Enter opens, # discards, other triage keys explain. A reply or forward draft (also one written elsewhere whose conversation is cached: Graph conversationId / Gmail threadId) marks its conversation's row and shows as a card under the messages; r/a (a reply) or f (a forward) carries on with it instead of starting another. A reply stays with its conversation: leaving the conversation puts it away quietly (`followScreen`, run by an effect), coming back shows it inline again without focus; an inline composer only takes the keyboard while focus is in it (`composerActive`), so the reader's keys work around it. Closed with Esc while its conversation shows, it stays a card there until you leave.
- [x] **Signatures.** One per account, made in Settings > Mail with the Tiptap editor (bold, italic, underline, lists, links) and stored as HTML cleaned to the composer's markup in the `signatures` setting, keyed by lowercase address. Keying by address means a signature survives sign-out and re-add, and send-as addresses can get their own later. Always added to new messages; added to replies and forwards when chosen. In the composer it's part of the message's rich text: a `Signature` node (`signatureNode.ts`, isolating, so Backspace doesn't merge it into your text) rendered as `<div class="peetmail_signature">` at the end. Drafts, undo send, Scheduled and server drafts carry it with no extra fields. `worthKeeping` ignores it, so an untouched message with a signature leaves no draft. `Ctrl+Shift+S` removes or restores it, and switching From swaps it unless it was removed. The caret starts above it. `compose_rich` keeps that div (and no other) and marks it `id="Signature"` like Outlook's, a line below the text. `docToText` sets it off with a blank line and `-- `. Not done: pasted Outlook signatures lose colours, fonts and pictures. A draft started in Outlook or Gmail comes in with its signature as plain lines (`import_draft_html` drops the div), so `Ctrl+Shift+S` there adds a second one.
  - **CodeTwo and similar server-side signatures** (researched October 2026 from CodeTwo's docs). In CodeTwo's cloud mode, an Exchange Online transport rule routes mail from the tenant's users through CodeTwo's Azure service, which adds the signature. That applies to any client, so Graph `sendMail`/`reply`/`forward` should be signed with no work from PeetMail. CodeTwo doesn't document Graph specifically; confirm with a real send from a CodeTwo tenant. Recipients get two signatures if the client adds one too, so each account has "My organisation adds my signature": PeetMail adds none and the composer says why. CodeTwo puts the signature under the latest reply by finding a reply separator from an unpublished list, falling back to the bottom. Graph's own reply markup is Outlook's, so placement should work. Don't put `<hr>` or layout tables in the composed text, which CodeTwo can mistake for a separator. Processed mail carries `X-CodeTwoProcessed: true`, which could let PeetMail suggest the setting (only on mail from colleagues, or in Sent Items when the admin enabled Sent Items Update). There's no API to fetch a CodeTwo or Outlook roaming signature: CodeTwo has no public API, and Microsoft has said Graph won't support roaming signatures. CodeTwo for Google Workspace hadn't shipped as of mid-2024.
- [x] **Formatted text in the composer.** Tiptap (StarterKit, no trailing node) in place of the textarea. Each paragraph is a line (Enter starts the next, an empty one is a blank line), as in Gmail's and Outlook's composers; Rust sends them as `<div>`s (`sanitize::compose_rich`, a strict allowlist: the editor's own markup, http/https/mailto links), so spacing is the same in every mail client. The plain-text part comes from `richtext.ts` (`docToText`: lists as `- `/`1. `, quotes as `> `, links as `text <url>`), also exposed as the editor's `data-text`. Ctrl+B/I/U, Ctrl+Shift+8/7 for lists, Ctrl+K in the text for a link (the palette everywhere else), Markdown shortcuts as you type, and a toolbar in the footer. In the text, Ctrl chords go to the keymap first (so Ctrl+Enter sends rather than adding a line break, Ctrl+Shift+B shows Bcc rather than quoting), the rest to the editor. Drafts queued before this have no `html` and go out as before.
- [x] **Acting on several conversations at once.** `x` selects, `Shift+J`/`Shift+K` extend, `ctrl+a` selects everything in the view; triage keys (`e` `#` `u` `s` `h`) then act on the whole selection, and one `z` undoes all of it. This is also how people clear a whole view in one go (select all, then `e`). The selection is a set of conversation keys in the store (`selection.ts`), apart from the cursor, and only the list acts on it: opening a conversation, changing view or searching clears it. Ctrl+A loads the rest of the list first. Rust applies a batch in one transaction (`threads_action`, `snooze_threads`), and the undo stack holds steps (`UndoGroup`), each one action or a batch. `u` on a mixed selection reads it all, and `s` flags it all, as Gmail does. Ctrl+click and Shift+click select with the mouse. In the preview layout the reading pane sums up the selection instead of showing a conversation (and doesn't mark the cursor's one read). Outbox ids are `AUTOINCREMENT` (migration 15): undo cancels ops by id, and reused rowids let it cancel a newer, unrelated op.
- [x] **Spam / junk.** A `junkemail` folder role: Graph syncs Junk Email (optional, a 404 skips it); Gmail's SPAM label maps to it (TRASH still wins), with a `labelIds=SPAM` listing at full sync and a one-time backfill (`gmail_spam:<id>`) for accounts synced before. `!` is Spam (`Action::Spam`: inbox, snoozed, archived and deleted mail to Junk; Graph moves to the well-known `junkemail`, Gmail adds SPAM and drops INBOX and the snooze label), and in the Junk view (`g !`) `!` and `e` are Not spam (back to the inbox, SPAM off); `#` there deletes, and its undo goes back to Junk. Junk, like Trash, stays out of All mail, search, Recent Opens, contact suggestions and other views' readers (`HIDDEN_ROLES`; `get_thread` takes the view it's opened from). Not done: Graph's beta `markAsJunk` (which also blocks the sender) and the Gmail-only "report phishing".
- [x] **Searching the server.** Local search covers only the cache window (90 days by default). Under the results (once all are loaded), or with `ctrl+Enter` (`search.server`), PeetMail searches every signed-in account the query covers (`server_search.rs`). `query.rs` translates the query: Graph `$search` KQL (`from:` `recipients:` `subject:` `hasAttachments:true`, words, phrases, `AND NOT`) and Gmail `q` (adds `is:unread|read|starred`, `{to: cc:}`); terms a server can't search (`is:focused|other|invite`, `account:`) are checked locally and `account:` picks the accounts. The newest 100 matches per account. Results are stored like synced mail, in their real folders (Graph: a folder not known yet counts as archive, Deleted Items and drafts are skipped; Gmail: by labels, spam and trash skipped), so the reader, bodies, triage and replies work unchanged. `search_cache` (migration 0016) marks them as results (`hit`) and as `added` when they weren't cached, and keeps them out of both prunes while the search is open; `list_threads` with `withServer` ORs the hits into the local matches. Opening a result fetches the rest of its conversation (Graph `$filter=conversationId eq`, Gmail `threads.get`). Changing the search text goes back to local results; closing the search (and starting the app) drops what was added, except snoozed mail.

### Tier 2: Superhuman-style power features

- [x] **Remind me if nobody replies** (`H` on a conversation, `Ctrl+Shift+H` in the composer). If no reply has arrived by the time picked, the conversation comes back to the top of the inbox with a "No reply" badge and a notification (`followups.rs`, migration 0025). Nothing moves, here or on the server, since what's waiting is mostly in Sent: the inbox scope also takes in conversations whose reminder has come up, until they're archived, deleted, snoozed or answered. A reply is mail in the conversation newer than when the reminder was set, not from you, not in Trash or Junk and not an automatic reply (told by its subject). It only comes up once a complete sync has begun since it was due (`accounts.mail_checked_at`; a folder that keeps failing holds it back for a day at most), so a reply still on the server counts. One set on a message counts from when that message went, and moves on if it went after the time picked. A message sent with a reminder goes through a draft on Graph, the only way to learn its conversation. Not done: reminders are on the PC they were set on, not synced; automatic replies aren't told by their headers.
- **Move to folder / label.**
  - [x] Outlook folders: synced, opened (`g l`) and moved to (`l`); see "Custom Outlook folders" above.
  - [x] Gmail labels (`labels.rs`, migration 0035): each sync lists them first (one request), and every message Gmail gives carries its label ids, so history keeps them current; mail cached before gets them once, from one listing a label (`gmail_labels:<id>`). They don't touch `folder_id`. `g l` opens one, as whole conversations with the label on any message outside Trash and Junk. `l` toggles one on each cached message (an `Op::Label` a message, so undo takes off only what it put on); Ctrl+Enter also archives, and a new name makes a label (the one thing that needs to be online). An op Gmail turns down is taken back, with the archive move that went with it (`Op::Move.back_to`). Colours come from `labels.get`, once a day each, as the list leaves them out. Not done: messages of the conversation older than the cache window aren't labelled or unlabelled (`threads.modify` would, but undo couldn't be exact); renaming and deleting labels; choosing colours.
  - [x] `label:` and `folder:` in search and splits: the same thing, by whole name or the end of its path; a label counts for the whole conversation, a folder for the messages in it. The server search sends Gmail the label's full name; Graph can't search by folder, so that's checked on what comes back. Gmail's API wants the label and the other words on the same message, so an older conversation labelled on another message than the one that matches isn't found.
  - Making an Outlook folder from the picker.
- [x] **Unsubscribe** with one key (`U`, `triage.unsubscribe`), from the `List-Unsubscribe` header, which comes with the body (`$select=body,internetMessageHeaders`; Gmail's `format=full` has it) and is kept in `mailing_lists` (migration 0024); bodies cached before that are asked for theirs once. A dialog says what will happen. Best first (`unsubscribe.rs`): the one-click POST (RFC 8058; public https hosts only, connected to at addresses checked to be public, no redirects, no cookies), an email to the `mailto:` address through the outbox (so it can be undone; one recipient, and the dialog shows its text, which the sender wrote), or the list's page in the browser, which is also where a refused POST ends. Not done: checking that a DKIM signature covers the header, as RFC 8058 asks.
- [x] **Mute a conversation** (`M`: archived, and new replies skip the inbox) and **block a sender** (`B`: their mail goes to Junk). `screen.rs`: each is a setting of its own (`muted:<account>:<conversation>`, `blocked_sender:<address>`), so they sync, holding the time of the newest mail when it was made. Graph's inbox rules (`MailboxSettings.ReadWrite`) and Gmail's filters (`gmail.settings.basic`) would do it on the server, but need more permission, so new mail is screened as a sync stores it, in the same transaction, and the move is queued: it never shows in the inbox here and isn't announced, but it waits in the server's inbox while PeetMail is closed everywhere. Only mail new to this device and newer than the rule is screened. Moving something back to the inbox moves the rule's start past it (`let_back`), which syncs, so a device that hasn't seen it yet leaves it there too. A screened move is dropped if the message has left the folder it was in by the time it goes out (`Op::Move.only_from`). Mail a server rule filed in a folder is screened for blocked senders, not for muted conversations. Capitals, because `m` is Maybe in an invitation. Not done: blocking a whole domain, and rules on the server.
- [x] **Hide quoted text.** `quotes.ts` finds the earlier messages a reply repeats, in the reader's frame, and folds them behind a "•••" button; `q` shows them in the whole conversation (`reader.quotes`). It knows Gmail's, Apple Mail's, Thunderbird's and our own quote elements, Outlook's header block (by id, which `sanitize.rs` keeps, or by its line's style, for bodies cached before and for desktop Outlook), and plain-text `>` lines. When unsure it folds nothing. A quote needs its "On … wrote:" or header block. Shown in full: answers between or after quoted parts, a message that speaks of answers inside ("below", "in red"; Outlook doesn't mark those), a message with nothing of its own, forwards, and the oldest message here (what it repeats isn't in the conversation). The body in the cache is unchanged, so search still finds the text.
- [x] **Moving through messages inside a conversation.** `.` and `,` step between messages (not `n`/`p`: with an invitation on screen `n` declines it), `o`/`O` open or fold one or all, and `r`/`a`/`f` answer the message you're on (`mail.focusedId`), which a click on a folded one also picks. Once it's answered, they're about the newest again.
- **Quote the selected text in a reply.**
- **Opening links from the keyboard.** A hint mode that labels the links in the open message, or a palette list of them.
- [x] **Where to go after archiving:** next, previous, or back to the list (Settings → Mail → Reading, `after_triage`, synced). It also decides which row is selected after archiving from the list with "previous".
- **Sender details in the right pane.** (An open message shows the sender's address since the default mail app work.) The sender's name, address and your recent conversations with them, beside or instead of Recent Opens. Later, a contacts list.
- [x] **Finding people you haven't written to** (`people.rs`, `people.svelte.ts`). Saved contacts are copied to `saved_contacts` (migration 0032; every 6 hours, whole) because Graph documents no search for them, and are suggested after the people in your mail. The organisation's directory (Graph `/users` with `startswith`, Google's `searchDirectoryPeople`) is asked as you type, after a 200 ms pause, for the account you're writing from; what it finds goes below what's showing, so nothing you're about to pick moves. Permission (`Contacts.Read` and `User.ReadBasic.All`; Google's `contacts.readonly`, `contacts.other.readonly` and, not for gmail.com, `directory.readonly`) is asked for on first use, offered when a name finds nobody; a directory already allowed for rooms or Teams chat is searched without asking. Not `/me/people`: Microsoft has it in maintenance. PeetMail's own Google project has to turn on the People API and list the three scopes. Not done: groups and distribution lists (they need an admin's approval), Outlook contacts in folders other than the default, a contacts list.
- [x] **Mark everything read** in a view, split, folder or search (`Ctrl+U`, `mark_view_read`), however much of it is loaded, as one undo step.
- **"Archive everything older than…"** in a view.
- [x] **Copy a link / open in Outlook or Gmail** (`W`, `mail::web_link`): Graph's `webLink`, and for Gmail the conversation at `#all/<thread id>` with `authuser`. A shared mailbox's `webLink` looks for the message in your own mailbox, so PeetMail makes the page Outlook would have ended up at, with the mailbox in it (`/mail/<address>/deeplink/read/<id>`; undocumented, checked on a real one). Outlook's site wants the ordinary message id for it, not the immutable one.
- [x] **Clicking a notification opens the conversation.** The notification plugin (2.8) reports clicks to `on_action`; `handoff.rs` keeps the conversation from the toast's `extra` until the page asks (`take_pending`), as Android's plugin does. A summary of several messages just brings the window back. Not done: on Windows a toast that has moved to the notification centre reports nothing; that needs toast activation (a COM activator, or a `peetmail://` URL scheme as the toast's launch action).
- [x] **Default mail app.** Email links (`mailto:`) from other apps, and in messages and events, start a message (`mailto.ts`; attachments and other headers in a link are ignored, Bcc always shows). Windows: `installer/hooks.nsh` registers PeetMail under HKCU, Settings opens Windows' own page (only the user may choose) and `AssocQueryStringW` says whether it's the default. Linux: the installed launcher has `MimeType=x-scheme-handler/mailto` and `%u`, and GIO sets the default (`mimeapps.list`). A link waits for the first sign-in, and for an event being edited. Not done: Android (an intent filter and a case in `PeetPlugin.kt`).
- **Editable keyboard shortcuts**, stored as overrides on the keymap registry ids.

- **Send later with the PC off.** Scheduled sends wait in the local outbox, so they go only while PeetMail runs. Graph can hold them (`PR_DEFERRED_SEND_TIME` on a draft, then send); Gmail's API has nothing for it, so those would need the sync server.
- [x] **Search by date**: `before:`, `after:` and `on:` (`query.rs`, `period`), on this PC's clock: days, months and years as `2026-10-03`/`2026-10`/`2026`, weekday and month names, `today`, `2w`, `"last week"`. `after:` includes the day named, `before:` doesn't, as in Gmail. Gmail is asked with exact times; Graph's KQL knows whole days, so it's asked for one more at each end and what comes back is checked here (`server_hits`). Not verified on a real mailbox: that Graph takes `received>=` in `$search` (its docs only show `received:`).
- [x] **Pictures in the text** (`pictures.rs`, `pictures.ts`, `pictureNode.ts`). A pasted picture is a draft file with a content id (`draft_files.content_id`, migration 0030) and an `<img src="cid:…">` in the text, so it goes through drafts, undo send and scheduling like an attachment; one deleted from the text keeps its file (Ctrl+Z) but isn't sent. A signature's logo is a `data:` URI in the signature, so settings sync carries it, made to fit 600×200 and 100 KB (the sync server takes 256 KB per setting); it becomes a `cid:` part when it's sent, named by its hash so a draft saved again doesn't add another. `pictures::content` does both, for sends and draft pushes. Graph: `isInline` and `contentId` on the attachment; a message with one goes by draft, not the one-call send. Gmail: `multipart/related`. Shown at most 640 wide, as Outlook doesn't fit pictures to the window. Server drafts bring in the pictures their text shows. Not done: resizing by hand, and pictures inside pasted documents and web pages. Not verified on real servers: `contentId` in an upload session (pictures of 3 MB and more), and that a reply's `comment` keeps the `<img>`.

### Tier 3: Outlook and workplace features

- [x] **Out-of-office replies** (`out_of_office.rs`, Settings → Out of office): Graph's `automaticRepliesSetting` and Gmail's vacation responder, with a note in the footer while on (checked every half hour). Each needs a permission asked for on first use (`MailboxSettings.ReadWrite`, `gmail.settings.basic`; PeetMail's own Google app has to list the second on its consent screen). Messages you don't edit go back exactly as the server had them. Not done: Android has no footer, so it only shows in Settings.
- **Categories and importance**, shown on rows and settable from the keyboard; `categories:` and `is:important` in the query language.
- [x] **Shared mailboxes** (`shared_mailboxes.rs`, migration 0033). One is an account row with `shared_via`, the account whose tokens open it (`AppState::signer`), so sync, threads, search, folders, drafts, snooze and the outbox need nothing of their own. Everything still asks Graph for `/me/…`; `mailbox_url` turns that into `/users/<address>/…` in `mail::graph_call` and `$batch`, the only ways to Graph, so a request for a shared mailbox can't reach your own. Sends and drafts set `from`. `Mail.ReadWrite.Shared` and `Mail.Send.Shared` are asked for when the first one is added. Graph can't list the mailboxes someone may open, so you type the address, and it's opened once before it's saved. It gets a split, `account:<address>`, ahead of the others (so Other doesn't take its mail); a whole address in `account:` now matches only that address. Notifications are off until turned on per mailbox. If someone shared only their inbox, that syncs and the rest is left out. Blocked senders are kept per shared mailbox (`blocked_in:`), so blocking someone yourself doesn't junk your colleagues' mail, and removing one first puts what you snoozed back in its inbox (`put_back_snoozed`). The list syncs as `shared_mailbox:<address>`. On a real mailbox the first sync's delta pages load with the `.Shared` permission, which Microsoft's reference doesn't list for it. Not verified there: the syncs after that, attachments of 3 MB or more (Microsoft lists a known issue with those), opening messages when only the inbox is shared, and which address forms besides the sign-in name open a mailbox. Not done: its calendar and answering invitations sent to it (`Calendars.ReadWrite.Shared`), telling your drafts from your colleagues'.
- **Send-as aliases** (another address of your own mailbox, a distribution list, Gmail's send-as addresses) in the From picker.
- **Rules.** Show server inbox rules, and "always move mail from this sender to…" from a conversation.
- **Read receipts**: ask for one when sending, and answer or ignore requests.
- [x] **"You forgot the attachment"**: sending a message that mentions one and has none asks first, in the composer (`forgotten.ts`; English; the signature, quotes and "your attachment" don't count). `ctrl+Enter` again sends it anyway, Esc goes back to writing. Scheduling asks too.
- [x] **Attachments**: a preview without opening another app (`AttachmentViewer.svelte`; `A`, or a click) and "save all" (`D`). Pictures are data URLs in an `<img>`; PDFs are drawn by PDF.js (`pdf.ts`, its `legacy` build, loaded on first use) as only WebView2 has a viewer of its own; text is shown as text. HTML attachments aren't shown: one can look like PeetMail. The name decides what a file is, not the sender's type. Not done: selecting text in a PDF, and PDFs whose CJK fonts rely on Adobe's character maps (1 MB more to ship). Its decoders for scans are in the app under `/pdfjs/` (vite.config.js).
- [x] **Always load images from this sender** (`I`, or the link above a message; `image_sender:<address>`, synced). They still go through Rust and are inlined, so the page itself never reaches the network. Not in Junk or Trash, where the address in From is most likely made up. A Gmail message with several addresses in From counts as from none of them.
- [x] **Print / save as PDF** (`Ctrl+P`, `print.ts`): the open messages as they are on screen, in a frame of their own whose `print()` is called, each message in a shadow root so its styles reach nothing else. No sender's script runs there either. Not on Android, whose webview can't print without Kotlin (`PrintManager`).
- [x] **Find in a conversation** (`Ctrl+F`, `find.svelte.ts`, `findText.ts`): opens every message and marks matches in their pages with elements, as older WebKitGTK lacks the CSS highlight API. Without case or accents, across formatting but not across lines; what's hidden (folded quotes) is left out.
- [x] **Zoom** for message bodies (`zoom.ts`, `message_zoom`, each PC's own): the CSS `zoom` of each body, and Ctrl+wheel.
- **Composer in its own window**, to write while reading other mail.

### Calendar

- [x] **Event reminders** (`reminders.rs`). `events.reminders` holds the minutes before the start (Graph's `isReminderOn`/`reminderMinutesBeforeStart`, Google's popup `reminders`, the calendar's `defaultReminders`; bare occurrences use their series master's), and `reminded_start`/`reminded_at` what has been shown, so each shows once, and again if the event moves. Checked every 5 s, and on Android in each background run, which looks one period ahead. A missed one shows until the event ends or is an hour in; more than three at once become a summary; the same meeting on two accounts (name, times and organizer) reminds once; declined and cancelled events don't. They show with PeetMail in front too. A click opens the event, Join (desktop) opens the meeting. Setting: Event reminders, on by default, per device. Not done: snoozing or dismissing a reminder, a default reminder for all-day Google events (the API doesn't give it out), Join on Android's notification, exact times with PeetMail closed on Android.
- [x] **Days outside the synced window** (30 days back, 120 ahead) are fetched when a view opens on them (`calendar::fetch_range`, Graph's plain `calendarView`, Google's `timeMin`/`timeMax`), every time, since delta doesn't report on them. They're kept in `events` with `outside = 1` (migration 0029), so what's cached shows at once and offline, and replaced once the window reaches them. If an account can't be asked, the view says events may be missing.
- [x] **Searching events** (`/` in the calendar; `calendar::search`, `eventSearch.svelte.ts`, `EventSearch.svelte`): what's on this PC as you type, by name, place, people, calendar and the start of the description, then the services for the rest: Graph's `/me/events` with `contains(subject,…)` (names only, and series as themselves, since `$search` isn't there for events), Google's `q` two years each way. What they find is kept like days outside the window. Of a series only the next and last time show. Not on a phone yet, where `/` and the search button search mail.
- [x] **Month view, and a full-screen day view** (`CalendarView.svelte`, `HoursView.svelte`, `MonthView.svelte`, `monthLayout.ts`): `D`, `W`, `M`, remembered on each PC. Not on a phone, which has the day.
- [x] **Google calendars beyond the primary one** (`gcal.rs`, migration 0034, `calendars.svelte.ts`, `GoogleCalendars.svelte`), each turned on or off in Settings → Calendar, per PC. Seeing which there are takes `calendar.calendarlist.readonly`, asked for when you choose Allow, which PeetMail's own Google project has to list. Each that's on syncs by itself, with its own sync token and default reminders; turning it off forgets its events. The same event can be in several under one id, so outside the primary calendar its `remote_id` is `<calendar>/<event>`, which is how edits, deletes and answers find their calendar. "owner" in Google's list is anyone who manages a calendar: whose it is, is `dataOwner`. One that isn't yours isn't your time when looking for a free one, and its invitations aren't yours to answer. Whether an event can have a Meet is in the list too, for each calendar. Not done: Outlook's other calendars, quick add into another calendar (the editor does), moving an event between calendars.
- [x] **Free/busy when inviting people** (`availability.rs`, `availability.svelte.ts`, `freeTimes.ts`, `GuestTimes.svelte`): under the guests in the editor, the day with when you, they and the room are busy, and the next times that suit everyone (weekdays 9 to 5, on the half hour, the next fortnight; `Ctrl+Shift+F`). Graph's `getSchedule` needs no permission PeetMail lacks, but not on personal accounts; Google's `freeBusy` needs `calendar.events.freebusy`, asked for the first time, which PeetMail's own Google project has to list. Whoever can't be seen says so and never counts as free. Suggestions still come when somebody required can't be seen, naming them: guests outside the organisation usually can't be, and no suggestion at all would be little help. Your own time comes from every calendar of your own here, also of accounts that are hidden; a Google calendar that's turned off isn't here. Not done: guests' working hours and time zones (Graph gives them out), your own working hours as a setting, showing which rooms are free in the room suggestions.
- Event time zones, and a second time-zone column.
- [x] **"Schedule a meeting" from a conversation** (`E`, `meeting.ts`): the people of the message you're on, else the newest from someone else, are the guests (Cc as optional) and its subject the title. A shared mailbox's goes in the calendar of the account that opens it.

### General

- **Chat** (Teams, WhatsApp and Signal; experimental, in its own window). Live messages need a webhook relay, probably the sync server. `docs/CHAT.md`.
- **Chat bridge**: one linked device for WhatsApp and Signal on your own server, for all your PCs, which otherwise each take one of the four or five there are. Works for Signal: `docs/CHAT-BRIDGE.md`.
- **Agent access**: coding agents on your PC read, sort and draft through a command-line program, `peetmail-cli`, and ask to send, which you approve in PeetMail. Planned in `docs/AGENT-ACCESS.md`.
- **Cloud sync** of settings, signatures, snippets, splits and the account list between devices, end-to-end encrypted through a self-hosted server. Planned in `docs/SYNC.md`.
- Density options (compact rows).
- An unread-only toggle per view (today only `is:unread` in search or a split).
