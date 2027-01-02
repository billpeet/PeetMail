# Getting started

PeetMail is a fast, keyboard-first mail and calendar app for Windows and Linux. It works with Microsoft 365, Outlook.com and Gmail, and puts all your accounts in one inbox.

## Install

### Windows

1. Download `PeetMail_<version>_x64-setup.exe` from the [releases page](https://github.com/billpeet/peetmail/releases).
2. Run it. It installs for you only, without needing an administrator.
3. Windows may say **"Windows protected your PC"**, because the installer isn't signed yet. Choose **More info → Run anyway**.

### Linux

PeetMail for Linux is one file, an AppImage, that runs on any mainstream 64-bit distribution from 2022 on: Ubuntu 22.04 and later, Debian 12 and later, Fedora, Arch, Linux Mint, openSUSE and others. Nothing is installed system-wide and you don't need root.

1. Download `PeetMail_<version>_amd64.AppImage` from the same [download page on GitHub](https://github.com/billpeet/peetmail/releases).
2. Put it somewhere it can stay, such as `~/Applications`, and make it executable: right-click → **Properties → Allow executing file as program**, or `chmod +x PeetMail_*.AppImage` in a terminal.
3. Double-click it, or run it from a terminal.

If it doesn't start, see [Troubleshooting](troubleshooting.md). To get PeetMail in your app menu, use a tool such as Gear Lever or AppImageLauncher, or turn on **Start when you log in** (below).

PeetMail keeps itself up to date after that; see [Updates](updates.md).

## Sign in

Press **Enter** (or click **Sign in with Microsoft**) and finish signing in in your browser. Work, school and personal Microsoft accounts all work. For Gmail, choose **Sign in with Google**.

Google shows **"Google hasn't verified this app"**, because PeetMail is for a small group and hasn't been through Google's review: choose **Advanced → Go to PeetMail**. If your organisation blocks PeetMail's sign-in, see [Your own sign-in app](your-own-app.md).

Add more accounts under **Settings → Accounts** (**Ctrl+,**). They share one inbox; a coloured dot shows which account each message belongs to, and `account:work` in a search shows one account.

### Shared mailboxes

If your organisation gave you a shared mailbox, such as `support@` or `sales@`, or access to a colleague's mail, add it under **Settings → Accounts → Add shared mailbox** and type its address. Microsoft can't tell PeetMail which ones you have. The first time, your browser asks you to allow PeetMail to use shared mail; some organisations want an administrator to approve that. You need **Full Access** to the mailbox, and **Send As** or **Send on Behalf** to write from it.

- **Give it its own tab** keeps its mail out of your **Inbox** tab. Without it, its mail joins yours there. Change or remove the tab under **Settings → Mail → Split inboxes**.
- Replies go out from the shared mailbox's address, and a copy goes in its own Sent Items. For a new message, choose it in **From**.
- What you do in it is done for everyone who uses it. Archiving, deleting, snoozing and marking as read all show for your colleagues, and so do drafts you leave there. Their drafts show in yours.
- You aren't notified about its new mail unless you turn that on under **Settings → Notifications & startup**.
- Senders you've blocked for your own mail still reach it. **B** on one of its messages blocks the sender there, for everyone who uses it.
- **Remove** takes it out of PeetMail. Mail you had snoozed goes back to its inbox first; nothing else in the mailbox changes.

Its calendar isn't included, so an invitation sent to it can't be answered from PeetMail. Outlook.com and Gmail accounts don't have shared mailboxes. Microsoft has known trouble with attaching files of 3 MB or more in a shared mailbox, so such a message may come back to you unsent.

## Find your way around

Everything has a keyboard shortcut. The ones to start with:

| Keys | |
|---|---|
| **j** / **k** | Next / previous conversation |
| **Enter** / **Esc** | Open / back to the list |
| **e** | Archive (mark done) |
| **#** | Delete |
| **!** | Spam (in Junk: not spam) |
| **g i** / **g e** / **g t** | Inbox / Done / Sent |
| **g h** / **g s** | Snoozed / Scheduled |
| **g a** / **g #** | All mail / Trash |
| **g !** | Junk |
| **g l** | Open an Outlook folder |
| **r** / **a** / **f** | Reply / reply all / forward |
| **c** | Write a new message (**Ctrl+Enter** sends) |
| **g d** | Drafts |
| **z** | Undo, including a send for a few seconds |
| **/** | Search |
| **h** | Snooze until later |
| **H** | Remind me if nobody replies |
| **l** | Move to a folder |
| **U** | Unsubscribe from a mailing list |
| **M** / **B** | Mute the conversation / block the sender |
| **.** / **,** | Next / previous message in the conversation |
| **Ctrl+F** | Find in the conversation |
| **A** / **D** | Look at the attachments / save them all |
| **Ctrl+P** | Print, or save as PDF |
| **Ctrl+=** / **Ctrl+-** | Larger / smaller messages (**Ctrl+0** puts them back) |
| **W** | Open in Outlook or Gmail on the web |
| **E** | Make a meeting with the people of the conversation |
| **Ctrl+U** | Mark everything in the view as read |
| **x** | Select a conversation (see below) |
| **2** / **1** | Calendar / mail |
| **D** / **W** / **M** | In the calendar: a day, a week, a month |
| **/** | In the calendar: search events |
| **3** | [Chat](chat.md) (Teams, WhatsApp and Signal), in its own window (early version) |
| **Ctrl+K** | Every command, searchable |
| **?** | All keyboard shortcuts |

The mouse works too, everywhere.

The icons down the left side are your mailboxes: Inbox, Done (what you've archived), Sent (which shows who you wrote to), Snoozed, Scheduled, All mail, Junk and Trash, each covering all your accounts. In Done, **e** puts a conversation back in the inbox; in Trash, **#** restores it. Snoozed lists conversations by when they come back (**h** changes the time, **u** brings one back now), along with the ones [waiting for a reply](#if-nobody-replies), and Scheduled lists messages waiting to send (**Enter** edits one, **#** cancels it). Mail is kept for your mail window (**Settings → Storage**), so older mail isn't in these lists.

Folders you've made in Outlook are under **Folders** in the sidebar (**g l**): type part of a name and press **Enter** to open one. Each shows its mail from your mail window. **l** moves the conversation you're on to a folder, and can also put it back in the Inbox or in Done; messages you sent stay in Sent. While a folder is open, **e** archives what's in it and **h** snoozes it (it comes back to your inbox). Anywhere else, **e** leaves mail that's already in a folder where it is, but **#** deletes the whole conversation, filed messages included. Make, rename and delete folders in Outlook; PeetMail picks up the changes.

In Gmail it's labels, and a conversation can have several. They show beside the subject, and **g l** opens one: every conversation with that label, archived or not. Press **l** on a conversation, or on everything you've selected, type part of a label's name and press **Enter** to add it, or to take it off if it's ticked. **Ctrl+Enter** adds it and archives the conversation, like Gmail's **Move to**. If there's no label with the name you've typed, the last line makes one; `Clients/Acme` makes Acme inside Clients. **Inbox** and **Done** are at the end of the same list. **e** in a label archives as it does anywhere, and the conversation stays under the label. PeetMail labels the messages it has: in a long conversation, ones from before your mail window keep the labels they have in Gmail. Rename, colour and delete labels in Gmail.

When you archive, delete, snooze or move the conversation you're reading, the next one opens. To go to the one before instead, or back to the list, change **After archiving or deleting** under **Settings → Mail**.

**Ctrl+U**, or the button above the list, marks everything in the view as read, including what's further down: one tab of the inbox, a folder, or what a search found. **z** undoes it.

**!** moves a conversation to Junk; in Gmail that's the same as Report spam. Check Junk (**g !**) now and then for real mail caught by mistake: **!** or **e** there marks it as not spam and moves it back to your inbox. Junk mail stays out of All mail and search.

Search (**/**) looks through the mail on your PC as you type: words, `from:`, `to:`, `subject:`, `is:unread`, `has:attachment`, `label:` (a Gmail label or an Outlook folder, by its whole name, as in `label:acme` or `label:"to do"`) and the rest. `after:`, `before:` and `on:` take a date: `2026-10-03`, `2026-10`, `october`, `yesterday`, `monday`, `2w` (two weeks ago) or `"last week"`, so `from:sam after:october` is Sam's mail since 1 October. For anything older than your mail window, press **Ctrl+Enter** (or **Search the server for older mail** under the results) and PeetMail asks Microsoft or Gmail too, showing the newest 100 matches from each account among the others. You can open, reply to and file them like any mail. They aren't kept: closing the search lets them go again.

A reply or forward opens under the conversation you're reading, so the messages you're answering stay in view above it. The original message is quoted under your reply when it's sent. **Esc** puts it away.

What you write is saved as you type, so nothing is lost if you close the message or PeetMail closes unexpectedly. A message you close without sending stays as a draft: a new message shows at the top of your Inbox marked **Draft**, and a reply stays with the conversation it answers. Move on to another conversation mid-reply and the reply waits there; come back and it's under the messages again (press **r** to carry on with it). **Drafts** (**g d**) lists them all: **Enter** opens one, **#** throws it away. **Ctrl+Shift+D** (or the bin at the bottom of the message) throws away the message you're writing.

Drafts are the same as in Outlook and Gmail: one you start here shows up there a few seconds later, and ones you start there show up here. If a draft is changed in both places, the last change wins. If something is attached in Outlook to a draft that's waiting to be sent from here, it isn't sent: it's back in Drafts for you to check.

Format as you write: **Ctrl+B**, **Ctrl+I** and **Ctrl+U** for bold, italic and underline, **Ctrl+K** to make a link, or the buttons at the bottom of the message. Markdown works as you type, too: `**bold**`, `*italic*`, a line starting with `- ` or `1. ` for a list, `> ` for a quote. Formatting pasted from documents and web pages is kept (pictures in it are left out; copy and paste those on their own).

To put a picture in the text, paste it (a screenshot, say), or press **Ctrl+Shift+P** or click the picture button to pick one. It goes where the cursor is. Click it and press **Delete** to take it out again. A kind of picture that some mail apps can't show, such as HEIC, is attached instead.

As you type a name in **To**, or invite someone to an event, PeetMail suggests people from your mail: **↑** and **↓** choose, **Enter** adds. To have it suggest people you haven't written to as well, allow it once for each account, either when a name finds nobody (**Look there too**) or under **Settings → Mail → Address suggestions**. It then looks in your saved Outlook or Google contacts and, for a work or school account, in your organisation's directory. The directory is the one of the account you're writing from, and needs a connection. A contact you've just added can take a few hours to show up. Groups and distribution lists aren't suggested; type their address.

**Ctrl+Shift+C** and **Ctrl+Shift+B** add Cc and Bcc. People in Bcc get the message, but no one else sees their addresses.

To attach files, press **Ctrl+Shift+A** (or the paperclip) to pick them, drag them from Explorer (or your file manager) onto the message, or paste them. (A pasted picture goes in the text: drag it on to attach it.) A message can carry up to 25 MB of attachments and pictures. A forward lists the original's attachments; remove any you don't want to pass on with its **×**. If your message mentions an attachment (in English) and has none, PeetMail asks before sending: attach it, or press **Ctrl+Enter** again to send without.

### Several conversations at once

Press **x** to select the conversation you're on, and **x** again to take it out. **Shift+J** and **Shift+K** select as you move down or up, and **Ctrl+A** selects everything in the view, including what's further down the list. With the mouse, Ctrl+click a conversation to select it and Shift+click to select everything up to it. The number selected shows at the top of the list.

While conversations are selected, **e**, **#**, **u**, **s**, **h**, **H** and **l** act on all of them: archive, delete, mark read, flag, snooze, remind if nobody replies or move to a folder (one account at a time). If only some are unread, **u** marks them all read; if they're all read, it marks them all unread (**s** does the same with flags). One **z** undoes the whole lot. **Esc** clears the selection, and so does opening a conversation or going to another mailbox. To clear a whole view in one go, press **Ctrl+A** and then **e**.

### If nobody replies

Waiting for an answer? Press **Ctrl+Shift+H** while you write (or click the bell next to **Send later**) and pick a time. If nobody has replied by then, the conversation comes back to the top of your inbox, marked **No reply**, with a notification. If somebody does reply, you hear nothing more about it. Out-of-office replies don't count. If your message goes out late (you were offline, say) and the time you picked has already passed, people get as long to answer as they would have had.

**H** (Shift+H) does the same for a conversation you've already sent or received; pressing it again changes or removes the reminder. You can archive the conversation meanwhile. Snoozed (**g h**) lists what you're waiting for, marked **If no reply**: **u** brings one back now, **h** gives it another time and **e** drops its reminder; the mail itself stays where it is. Once one is back in your inbox, **e** is done with it, **h** puts it off, and writing again settles it.

Reminders are kept on the PC you set them on, and come up while PeetMail is running there and can check for new mail.

### Muting and blocking

**M** (Shift+M) mutes a conversation, for one that goes on without you. It's archived, and new replies go straight to Done without a notification. It's marked with a crossed-out bell there and in search; **M** again unmutes it, and new replies come to your inbox.

**B** (Shift+B) blocks the sender of the message you're on. Their messages in that conversation go to Junk, and so does what they send from then on; other people's stay. If you move one of their messages back to the inbox, it stays there. **B** on one of their messages in Junk unblocks them, and **Settings → Mail → Reading** lists everyone you've blocked. The mail that's in Junk by then stays there.

**z** undoes either. PeetMail does this itself as new mail comes in, so it works while PeetMail is running, on any of your PCs if you use [settings sync](sync.md). With PeetMail closed everywhere, that mail waits in your inbox in Outlook or Gmail until you next open it. The people you block aren't told.

## Reading

In a conversation with several messages, **.** goes to the next one and **,** to the one before, opening it. A frame shows which one you're on, and **r**, **a** and **f** answer that one; otherwise they answer the newest. Clicking an older message open does the same. **o** opens or folds the message you're on, and **O** (Shift+O) all of them.

**Ctrl+F** finds text in the conversation you're reading, in every message of it. **Enter** goes to the next match, **Shift+Enter** to the one before, and **Esc** closes it. Capitals and accents don't matter. Quoted text that's folded away isn't looked in: press **q** first to include it.

A reply usually repeats the messages before it. PeetMail folds those away, since they're already in the conversation above: press **q** to show them in every message, or click **•••** in one. Forwarded messages show in full, and so does the oldest message you have in a conversation, as what it repeats isn't on your PC.

Some people answer inside the quoted text. PeetMail leaves a message whole when it can tell: when there's an answer between or after the quoted parts, or when the message says so ("see below", "in red"). Outlook doesn't mark such answers, so if a reply seems to be missing something, press **q**.

Mail from a mailing list says so at the top. Press **U** (Shift+U) or click **Unsubscribe** to leave the list: PeetMail tells you how it will do that, and does it when you press **Enter**. Some lists take a request straight from PeetMail, some want an email (sent from the account the mail came to; you see what it says first), and some have a page of their own, which opens in your browser. For mail from senders you don't know, press **!** (spam) instead: unsubscribing tells them someone reads your mail.

## Attachments, printing and size

Click an attachment to look at it: pictures, PDFs and text files show in PeetMail. **A** does it from the keyboard, **←** and **→** go through the rest, **s** saves the one you're on and **o** opens it in its own app. A double-click opens it there straight away. Other files, such as Word documents, are saved by a click. Saved files go in your Downloads folder; **D** or **Save all** saves everything on the message.

**Ctrl+P** prints the messages that are open in the conversation, so fold the ones you don't want (**O** opens or folds them all). Folded quotes aren't printed. To make a PDF, choose **Save as PDF** or **Print to File** as the printer.

**Ctrl+=** and **Ctrl+-** (or Ctrl and the mouse wheel) change the size of messages, and PeetMail keeps it for next time. It's also under **Settings → Mail → Reading**.

**W** opens the message in Outlook or Gmail on the web, for anything PeetMail doesn't do. **More actions** can copy its link, which works for people who can open that mailbox.

## Out of office

Under **Settings → Out of office**, turn on replies for an account and write what they say. Leave the dates empty to start now, or choose when they start and end. With Outlook you can write another message for people outside your organisation. It starts as a copy of the first; after that, changes to one don't touch the other. The first time, PeetMail asks for permission in your browser.

Outlook or Gmail sends the replies, so they go out with your PC off, and what you set in either place shows in both. While they're on, **Out of office** shows at the bottom of the window; click it to turn them off.

## Your mail on this PC

PeetMail keeps recent mail on your PC, so it opens instantly and you can read it offline. How much it keeps is under **Settings → Storage**. An open message shows the sender's address next to their name. Check it when a message asks for money or a password: a name can say anything, the address is harder to fake. Pictures in messages are blocked until you press **i**, so senders can't tell when you've read their mail. For a sender you trust, choose **Always load from** above the message, or press **I** (Shift+I), and theirs load by themselves from then on, except in Junk and Trash. **Settings → Mail → Reading** lists them. PeetMail won't open files that can run programs (such as `.exe` or `.js`) with a double-click; save them instead, and only open them if you trust the sender.

On KDE Plasma, the down chevron minimises the window. The up chevron maximises it and changes to a diamond you can click to restore the previous size.

Closing the window keeps PeetMail running in the tray, so you still get new-mail notifications. **Ctrl+Q** quits. Click a notification to open its conversation. Mail that a rule puts straight into a folder isn't announced unless you turn on **Include mail filed in folders**. **Settings → Notifications & startup** changes both, and can start PeetMail when you sign in to your computer.

Your calendar from a month back to about four months ahead is kept on your PC, so it works offline. Go further and PeetMail fetches the days as you open them, and says so if it can't.

In the calendar (**2**), **D**, **W** and **M** show a day, a week or a month. **←** and **→** go to the one before or after, and **T** goes back to today. In a month, click a day's number to open that day.

To find an event, press **/** in the calendar and type part of its name, its place or who's in it. PeetMail looks on your PC first, then asks Outlook and Google for events further back or ahead; Outlook looks only at their names, and Google two years each way. An event that repeats is listed once for the next time and once for the last, or under **Repeating events** when Outlook has it and none of its days are on your PC. Accounts you've hidden aren't searched.

A Google account can have several calendars. To show more than your own, choose **Allow** under **Settings → Calendar**. The ones that show in Google Calendar then show here, and you can turn each on or off. Events carry a dot in their calendar's colour. When you make an event in the event editor, you can put it in any calendar that shows and that you may change. One that's off doesn't count when PeetMail looks for a free time, and neither do other people's. With Outlook, PeetMail shows your own calendar.

To give an event an online meeting, tick **Teams meeting** (**Google Meet** on a Google calendar) in the event editor, or press **Ctrl+M** there. The join link is added when you save. If Google won't add one (some organisations turn Meet off), the event is saved without it and PeetMail tells you.

To meet with the people of a conversation, press **E** (Shift+E) on it, or choose **Schedule a meeting** in its menu. The event editor opens with them as guests, anyone in Cc as optional, and the subject as the title. The invitation goes out when you save.

Under the guests of a meeting you see the day, with when you, they and the room are busy. PeetMail offers the next times on a weekday between 9 and 5 that suit everyone; **Ctrl+Shift+F** goes to the first, and again to the one after. You can also click in the day. Optional guests don't hold up a suggestion. **Can't tell** means PeetMail can't see that person's calendar, which is usual outside your organisation: they may be busy, so the suggestions name whoever they don't count. For a repeating meeting it looks at the first time only. On Google Calendar, allow it once when PeetMail asks, or later with **See when your guests are free**. Personal Outlook.com accounts can't see when others are free.

PeetMail reminds you about calendar events at the time set on each one, even while you're using it. Click the reminder to open the event, or **Join** to go straight to an online meeting. Open an event to see its reminder, and press **e** there to change it. If your PC was asleep when a reminder was due, it shows when you're back, unless the event is over or started more than an hour ago. If Outlook or another app reminds you too, turn off **Event reminders** under **Settings → Notifications & startup**.

To write in PeetMail when you click an email address on a web page or in another app, make it your **Default mail app** under **Settings → Notifications & startup**. Windows has you choose it in its own settings: find **MAILTO** in the list there and pick PeetMail. On Linux, PeetMail has to be installed first (**Settings → Updates**); a portable AppImage can't be the default. The link only fills in a new message: nothing is sent until you send it.

On Linux the tray icon needs a desktop that shows tray icons: KDE, Cinnamon, Xfce and Ubuntu's GNOME do; plain GNOME (Fedora, Debian) needs the *AppIndicator and KStatusNotifierItem Support* extension. Without a tray, open PeetMail again from wherever you started it and the running window comes back.
