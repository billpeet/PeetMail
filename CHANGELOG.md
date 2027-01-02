# What's new in PeetMail

Changes you can see, newest first. PeetMail shows the lines you haven't seen after it updates, and the whole list under Help.

<!--
For whoever changes the app: every change a user can notice adds one line under
"## Unreleased" in the same commit. Write what changed for them, not how ("Ctrl+Enter
sends even while address suggestions show", not "fix keydown handler"). One line per
change; Markdown is fine (`code`, **bold**, links). `pnpm version:set <version>` turns
Unreleased into that version's section when cutting a stable release.
-->

## Unreleased

- Coding agents on your PC, such as Claude Code, can read your mail, saved contacts and chats: turn it on under **Settings → Agents** and tick the accounts they may read. It's off until you do. With **Let them sort your mail and write drafts** on they can archive, snooze, move, label, flag and delete too, and write drafts. They can ask you to send one, or a message in Teams, WhatsApp or Signal: PeetMail shows you the whole message, and it only goes if you say so. The same goes for a reaction, and for marking a chat as read. You can undo what they did, days later as well. Read **Help → Agents** first: what an agent reads also goes to the company that runs its model.
- Undoing a delete of a snoozed Gmail conversation takes it out of Gmail's Trash, also when Gmail had heard of the delete already.
- Undoing **Not spam** blocks the sender as before.
- If a draft you have open is deleted in Outlook or Gmail, closing it keeps your text as a new draft.
- A chat message you send right after opening the chat no longer vanishes from it until the next refresh.
- A chat bridge for Signal and WhatsApp: if you run your own sync server, one linked device there can serve all your PCs, instead of each taking one of Signal's five places and one of WhatsApp's four. What you send or read on one PC shows on the others. The chat list says **via chat bridge** under your number on a PC that uses it. A PC that's linked itself changes over with **Use your chat bridge**, and keeps its messages. It can add its older WhatsApp messages for your other PCs, with the pictures it has. If you lose a PC, **Settings → Chat bridge → Replace the keys** keeps new messages from it, once you have signed it out. **Help → Chat bridge** has how to set it up, and what to know first.
- On Hyprland, Sway and other tiling desktops, PeetMail fits its tile instead of looking squashed when the tile is narrow or short.
- Signal in the chat window: link your phone with a code, bring your messages along, and read, answer and search your chats beside Teams and WhatsApp. Signal doesn't officially support other apps, so read about the risk under **Help → Chat** first. It's an early version.
- WhatsApp in the chat window: link your phone with a code, and read, answer and search your chats beside Teams. WhatsApp doesn't officially allow other apps to connect, so read about the risk under **Help → Chat** first. It's an early version.
- The chat window shows the chats of all your accounts in one list, Teams and WhatsApp together, each with a coloured dot for where it's from. Click an account at the bottom left to hide its chats or show them again, or press **a** to see one account at a time. It opens without a Microsoft account, too.
- A program attached to a message can't get past PeetMail's refusal to open it by having an invisible character at the end of its name.
- Your Outlook folders are in PeetMail: press `g` then `l` (or **Folders** in the sidebar) and type part of a folder's name to open it. Mail in them, including what your rules file as it arrives, now shows in All mail and search. The first sync after updating can take longer while they're fetched.
- Press `l` to move a conversation, or everything you've selected, to a folder. `z` undoes it.
- Gmail labels: they show on your mail, `g` then `l` opens one, and `l` adds one to a conversation or takes it off. **Ctrl+Enter** there archives it too, and typing a new name makes a label.
- A message with large attachments sent from Gmail isn't returned to Drafts when Gmail is briefly too busy: PeetMail tries again.
- Google Meet is offered for new events on your own Google calendar, which it wasn't for most accounts. If Google won't add a link, the event is saved without one and PeetMail says so.
- Find mail by label or folder with `label:`, as in `label:acme is:unread`. It works in splits too.
- Act on several conversations at once: **x** selects one, **Shift+J** / **Shift+K** select as you move, and **Ctrl+A** selects everything in the view. **e**, **#**, **u**, **s** and **h** then archive, delete, mark read, flag or snooze them all, and one **z** undoes the lot. **Esc** clears the selection. With the mouse, Ctrl+click and Shift+click.
- Find in a conversation with **Ctrl+F**: it looks in every message, **Enter** goes to the next match and **Shift+Enter** to the one before. In the list, **Ctrl+F** searches your mail.
- Step through the messages of a conversation with `.` and `,`. `r`, `a` and `f` then answer the message you're on, and so they do after you click an older one open. `o` opens or folds a message, `O` all of them.
- The earlier messages a reply repeats are folded away, so a long conversation is only what each person wrote. Press `q`, or click **•••** in a message, to show them.
- Be reminded when nobody replies: press **Ctrl+Shift+H** while writing a message, or `H` on a conversation, and pick a time. If no reply has come by then, it's back at the top of your inbox. Snoozed (`g` then `h`) lists what you're waiting for.
- Mute a conversation with `M`: it's archived, and new replies skip your inbox without a notification. Do it again to unmute.
- Block a sender with `B`: their mail goes to Junk. **Settings → Mail** lists who you've blocked. Muting and blocking work while PeetMail is running somewhere.
- Leave a mailing list with `U` (or **Unsubscribe** at the top of its messages). PeetMail says how it will do it, then sends the request, writes the email or opens the list's page for you.
- **Junk**: a new mailbox (**g !**) with the mail your provider caught as spam, including Gmail's Spam, so a real message caught by mistake isn't lost. **!** marks a conversation as spam; in Junk, **!** or **e** moves it back to your inbox. **z** undoes either.
- Mark everything in a view as read with **Ctrl+U**, or the button above the list. `z` undoes it.
- Choose where you go after archiving or deleting a conversation: the next one, the one before or back to the list, under **Settings → Mail → Reading**.
- Search older mail: in a search, **Ctrl+Enter** (or **Search the server for older mail** under the results) asks Microsoft or Gmail for matches from before your mail window. They show among the other results and open, reply and file like any mail, without filling up your PC.
- Search by date with `after:`, `before:` and `on:`, as in `from:sam after:october` or `on:"last week"`. It works in splits and when searching the server too.
- PeetMail checks for mail once, not again and again, after a long sync during which you kept working.
- Look at attachments without leaving PeetMail: click a picture, a PDF or a text file, or press `A`. The arrows go to the next one. A double-click still opens a file in its own app, and the button on each one saves it.
- Save all of a message's attachments at once with `D`, or **Save all** beside them.
- Print a conversation or save it as a PDF with **Ctrl+P**: the messages you have open, without PeetMail around them.
- Make messages larger or smaller with **Ctrl+=** and **Ctrl+-**, or Ctrl and the mouse wheel. **Ctrl+0** puts them back.
- Make a meeting out of a conversation with `E`: its people are the guests and its subject is the title.
- See when guests and rooms are free while you plan a meeting, beside your own calendar, and jump to the next time that suits everyone with **Ctrl+Shift+F**. For Outlook work accounts and Google Calendar, for people whose calendar you may see; Google asks for permission the first time.
- See a month of your calendar, or a single day, as well as the week: **M**, **D** and **W** in the calendar switch.
- Search events with **/** in the calendar: by name, place or person, and by name further back and ahead than what's on your PC.
- Show your other Google calendars, like shared ones and holidays: allow it under **Settings → Calendar**, where you also choose which ones show. New events can go in any you may change.
- Open a message in Outlook or Gmail on the web with `W`, or copy its link from **More actions**.
- Shared mailboxes (Microsoft 365): add `support@` or `sales@` under **Settings → Accounts → Add shared mailbox** and read, answer, file and search its mail like your own. It can have its own inbox tab, and what you send from it goes out from its address.
- Address people you haven't emailed before: as you type a name in a message or an invitation, PeetMail can also suggest your saved Outlook or Google contacts and people in your organisation. It offers when nobody in your mail has that name, and asks for permission once; **Settings → Mail → Address suggestions** has it too.
- Set out-of-office replies for Outlook and Gmail under **Settings → Out of office**, now or for dates ahead. The bottom of the window says so while they're on. Each account asks for a new permission the first time.
- Paste a picture into a message and it goes in the text, where the cursor is, instead of being attached. **Ctrl+Shift+P**, or the picture button, picks one from a file. Drafts from Outlook and Gmail keep theirs too.
- Signatures can have a logo: paste it, or use the picture button, under **Settings → Mail → Signatures**.
- If a message you're sending mentions an attachment and has none, PeetMail asks before it goes. Press **Ctrl+Enter** again to send it anyway.
- PeetMail reminds you about meetings and other events at the time set on each one, with a **Join** button for online meetings (on a computer). Click the reminder to open the event. If another calendar app already reminds you, turn these off under **Settings → Notifications & startup → Event reminders**.
- Themes: pick from eight under **Settings → Appearance** or with **Ctrl+K**, each with a dark and a light look, or have PeetMail match your system. Make your own from a background and an accent colour, and share it as text. PeetMail stays dark until you change it. See Help (**F1**) → Themes.
- New and existing events can get a Teams meeting (Google Meet on Google calendars): tick **Teams meeting** in the event editor or press **Ctrl+M**, and the join link is added when you save.
- Invitations to recurring meetings now show the RSVP card, with the next meeting and how the series repeats. Answering covers the whole series, and **Show in calendar** opens the series, so deleting or editing it there says it means every meeting.
- The calendar shows your events on any date. Before, weeks more than about four months ahead (or a month back) looked empty even when they weren't. If they can't be loaded, it says so.
- PeetMail can be your default mail app: turn it on under **Settings → Notifications & startup**, and email links on web pages start a message in PeetMail. On Linux, install PeetMail first (**Settings → Updates**).
- Clicking a new-mail notification or a reminder opens its conversation, and clicking a Teams chat one opens the chat window. (On Windows that works while the notification is on screen, not later from the notification centre.)
- New mail that a rule files straight into a folder can be announced too: turn on **Settings → Notifications & startup → Include mail filed in folders**.
- Images can always load from senders you trust: use the link above a message, or `I`. In Junk and Trash they still wait for you to ask.
- Open messages show the sender's email address next to their name, so a message that only pretends to be from someone you know is easier to spot. Point at the recipients to see their addresses.
- PeetMail runs on Linux: download the AppImage from the releases page, and it works on Ubuntu, Debian, Fedora, Arch and other mainstream distributions, and updates itself like the Windows version. Saved sign-ins are kept encrypted with your desktop's keyring. See Help → Getting started.
- On Linux, shortcuts such as `e` keep working after you click inside a message, and links in messages open.
- PeetMail runs on Android phones (Android 17 and newer): download `PeetMail_<version>_arm64.apk` from the releases page. It checks for mail and sends what's waiting with the app closed. See Help (**F1**) → PeetMail on Android.
- Early version: read and answer your Microsoft Teams chats in a window of its own. Press **3** and connect a work or school account. Chats open straight from your PC and work like your mail: **e** moves one to Done until somebody writes in it again, **h** snoozes it, and **/** finds chats, people and messages. With settings sync on, new messages show as they arrive and PeetMail notifies you, even with the window closed (**m** mutes a chat). Whoever runs your sync server needs to update it first. Without it, they show when you open the window, come back to it or press **Ctrl+R**. See Help (**F1**) → Teams chat.
- Your settings can follow you between PCs: splits, snippets, signatures and preferences sync through a server you or your organisation runs, encrypted on your PC first so the server can't read them. Turn it on under **Settings → Sync**; see Help (**F1**) → Syncing settings.
- With settings sync on, an account you add on one PC is offered on your others (**Settings → Accounts → On your other PCs**), and signing an account out asks whether it's for this PC only or everywhere.
- Updates show their progress, survive a restart and install quietly. PeetMail then returns to the conversation you were reading, and tells you if an update failed. Choose under **Settings → Updates** whether they download by themselves, also on metered connections.
- Switch between Stable and Canary in Settings → Updates. You can return to an older Stable release when it supports your mailbox data, or wait for the next compatible release.
- A message from an Outlook account goes out once, even if the connection drops just as it's sent. Before, it could go twice or stay in Drafts as well. When PeetMail can't find out whether it went, it says so and puts the message back in Drafts.
- A message you take back, or that the mail server refuses, is back in Drafts straight away, exactly as you sent it. The last words typed before sending could be missing.
- Drafts you start in Outlook or Gmail keep everything when you finish them in PeetMail: their pictures, attached emails, files you add or swap in either app, and their place in the conversation. If a file is added in Outlook to a draft that's waiting to be sent, the draft comes back to Drafts for you to check.
- A saved or scheduled reply or forward always goes out with the message you wrote it for. Before, if that message had been deleted, a newer one could take its place.
- Outlook folders and inboxes with more than 5,000 messages in the time you keep mail for are fetched whole. Before, some of them were left out. The first sync after updating takes longer if you have one.
- What you do offline, or while an account needs signing in again, waits until it can go out, however long that takes. Before, PeetMail gave up after about ten minutes: a message went back to Drafts, and mail you'd archived or moved stayed where it was in Outlook or Gmail.
- Undo now always reverses an action on the server too. Before, pressing **z** soon after another change could leave the undone action in place in Outlook or Gmail and drop that other change.
- `z` takes back the last thing you did. Before, it took back a message you'd just sent, even if you had archived something since.
- Replying from the list answers the newest message, also when it came after you last opened the conversation.
- A message you send no longer waits behind a long list of other changes, such as marking a full mailbox as read.
- A Gmail message can't use a trick in its sender's name to look like it's from another address.
- Email links inside messages and events start a message in PeetMail instead of opening another mail app.
- Sent shows who each message went to instead of your own name.
- Scheduling a reply no longer stops PeetMail noticing when you move or delete the original in Outlook or Gmail.
- Declining one meeting of a recurring series shows as declined straight away.
- A snoozed conversation coming back no longer sometimes also shows up as new mail, or drops down the list, when a sync was running at that moment.
- The calendar follows the date: a day or week view left on today moves to the new day after midnight, or when you come back to your PC on a later day.
- If an invitation's meeting details can't be loaded, PeetMail now tells you instead of leaving the RSVP card out without a word.
- Caps Lock no longer changes what the shortcut keys do.
- Setting a link in a signature no longer saves the signature before you're done.

## 0.2.0 — 2026-10-30

- **Signatures**: set one for each account in **Settings → Mail**. It goes under new messages, and under replies and forwards if you choose. Change it for one message in the composer, or take it off with **Ctrl+Shift+S**. If your organisation adds signatures itself (CodeTwo, Exclaimer), tick that option and PeetMail won't add a second one.
- **Esc** in an address field closes the contact suggestions; press it again to close the message.
- Drafts: what you write is saved as you type, and kept in step with your drafts in Outlook and Gmail (the last change wins). **Esc** closes a message and keeps it as a draft, and so does starting another one; nothing is lost if PeetMail closes unexpectedly. New drafts show at the top of your Inbox. A reply stays with its conversation: move to another one mid-reply and it waits there, under the messages, for when you come back (**r** carries on with it). **g d** lists every draft; **Ctrl+Shift+D** throws one away.
- Pressing **f** (or Reply all) while writing a reply now switches to the new message instead of leaving the reply on screen.
- Format your messages: bold, italic, underline, lists, quotes and links, with **Ctrl+B**, **Ctrl+I**, **Ctrl+U**, **Ctrl+K** (in the text), the buttons at the bottom of the message, or Markdown as you type (a dash and a space starts a list, for one). Formatting pasted from documents and web pages is kept.
- Bcc: **Ctrl+Shift+B** or the Bcc button adds blind copies to new messages, replies and forwards. Forwards also keep their Cc now.
- Double-click an attachment to open it in its app. A single click still saves it to Downloads. Files that can run programs (`.exe`, `.js` and the like) aren't opened this way.
- Attach files to new messages, replies and forwards: **Ctrl+Shift+A** or the paperclip picks them, or drag them onto the message, or paste them (screenshots too). Forwards list the original's attachments, and you can remove any you don't want to send on.
- Changes to a recurring meeting and to one of its occurrences (accept the series, then decline one day) reach the server in the order you made them, even when the connection drops in between.
- Deleting an event you've only just created, while it's still being saved, now deletes it, instead of it coming back a moment later.
- In the event editor, room and guest suggestions no longer close under you when you click back into the field straight after removing a room or guest.
- A message whose send hits a brief network hiccup goes out a second later, instead of waiting up to a minute. Quick changes to one message (flag, then unflag) still reach the server in the order you made them when a connection drops.
- Snoozed (**g h**) and Scheduled (**g s**) open as lists in the main window instead of pop-ups. In Snoozed, **e** and **#** archive and delete too.
- The left sidebar lists your mailboxes: Inbox, Done, Sent, Snoozed, Scheduled, All mail and Trash, across all your accounts. **g e**, **g t**, **g a** and **g #** open Done, Sent, All mail and Trash. In Done, **e** puts a conversation back in the inbox; in Trash, **#** restores it.
- Search no longer shows mail from accounts you've signed out of.
- Mail you archive or delete anywhere (Outlook, Gmail, your phone) is now kept in PeetMail too, within your mail window: search finds archived mail and conversations show it. The first sync after updating takes a little longer while it fetches.
- Replies and forwards open under the conversation you're reading, like Outlook, so the earlier messages stay in view while you write. New messages still open on their own.
- PeetMail warns you, with what to do, when your disk is nearly full, your PC's clock is wrong, it can't save to its folder, WebView2 is out of date, or its mail cache looks damaged after an update.
- **Help → Report a problem**: send feedback to the developers from PeetMail (with diagnostics if you like), write an email instead, or save a diagnostics file with no personal details in it.
- **Help** (**F1**): getting started, updates, privacy, troubleshooting and every keyboard shortcut, built into PeetMail.
- Keyboard shortcut lists show arrow keys as arrows (← →) and Page Up/Down as PgUp/PgDn.
- Settings is organised into pages (Accounts, Mail, Calendar, Notifications, Storage, Updates, Privacy) with a sidebar. **Ctrl+PageUp** and **Ctrl+PageDown** move between them, and **Ctrl+,** opens the one you used last.
- After an update, **What's new** shows what changed since you last looked. The full list is in the command palette (What's new) and under Settings → Updates.
- PeetMail has its own icon: a **P** whose bowl is a key with an envelope on it, in the taskbar, Start menu, tray and title bar.
- Sign in with **Microsoft** or **Google** straight away, with no app registration to set up. Using your own sign-in app is still possible under Settings → Advanced.
- PeetMail updates itself. A new version downloads in the background; **Ctrl+Shift+U** (or the footer) restarts into it. Choose Stable or Canary under Settings → Updates.
- Crash reports and usage data help find and fix problems. Mail, addresses, names and search words are never included; turn either off under Settings → Privacy.
- **Ctrl+Enter** sends even while address suggestions are showing.
- Events can repeat: set a schedule when creating an event, and edit or end a series.
- Create and edit events in full (attendees, location, description, online meeting), and delete or cancel them.
- Room suggestions when choosing a location for a Microsoft 365 event.
- Join links are found in an event's location or description too, with a **Join** button on the calendar.
- Quick add and the event editor work from the keyboard: Tab moves through the fields without stopping on the formatting buttons.
