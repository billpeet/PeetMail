# Chat

PeetMail can show your Microsoft Teams, WhatsApp and Signal chats in a window of its own. This is an early version: it reads and writes chats, and leaves the rest to those apps.

Press **3** (or the speech bubble on the left, or **Open chat** on the tray icon) to open it.

## All your chats in one list

Chats from every account you've connected show together, the latest on top. With more than one account, each chat has a dot in its account's colour, and the top of an open chat says where it is, so you know where your answer goes.

Your accounts are listed at the bottom left. Click one to hide its chats, and again to show them, as in your mail. One always stays. Press **a** to see one account at a time, and after the last one, all of them. PeetMail remembers what you've hidden.

A hidden account still gets its messages, notifies you, and shows how many of its chats have something new. Searching and starting a chat leave it out. Clicking one of its notifications shows it again.

## Connecting Teams

Choose **Connect** (beside the account at the bottom left, once another is connected) and approve it in your browser. PeetMail asks to read and send your chats, and to look up people in your organisation. It needs a work or school account; Microsoft doesn't let apps read chats on personal ones. If Microsoft says an administrator has to approve it, ask your IT team. If you use [your own sign-in app](your-own-app.md), add the chat permission to it first.

## Connecting WhatsApp

**Know the risk first.** WhatsApp has no official way for other apps to connect to a personal account, and its terms don't allow it. It could restrict or ban your number. That's rare with ordinary use, and PeetMail sends nothing you didn't, but it's a risk you take.

Choose **Link WhatsApp** (or **Add WhatsApp**, at the bottom left) and **Show the code**. On your phone, go to **Settings → Linked devices → Link a device** and scan it. PeetMail shows up on that list, next to WhatsApp Web. Keep WhatsApp open on your phone until your chats are here, which can take a few minutes.

PeetMail gets the messages your phone sends when it's linked, usually the recent months and not everything. After that, messages show as they arrive. When PeetMail is closed they wait, and come in the next time it runs. WhatsApp unlinks PeetMail if you don't run it for about a month, or don't use WhatsApp on your phone for two weeks.

If WhatsApp disconnects PeetMail, tells it to slow down or restricts your number, PeetMail stops and says so under the list. It doesn't try again until you press **Connect again**. Your messages stay on this PC.

To disconnect, press the unplug button beside your number. You choose whether its messages are deleted from this PC as well.

## Connecting Signal

**Know the risk first.** Signal has no official way for other apps to connect, and PeetMail isn't approved by it. We don't know of anyone who lost their account over it, but that's a risk you take. It can also stop working when Signal changes something, until you update PeetMail.

Choose **Link Signal** (or **Add Signal**, at the bottom left) and **Show the code**. On your phone, go to **Settings → Linked devices → Link a new device** and scan it. Signal then asks whether to transfer your messages: say yes if you want your chats here, and keep Signal open until they've arrived. Without that you only get what's new. Pictures and files from more than about six weeks ago often stay on your phone.

After that, messages show as they arrive. When PeetMail is closed they wait, and come in the next time it runs. Signal unlinks PeetMail if you don't run it for 45 days.

Signal allows five linked devices, and WhatsApp four. If you use PeetMail on more PCs than that and run your own sync server, a [chat bridge](chat-bridge.md) takes one place for all of them.

If your phone unlinks PeetMail, or Signal refuses it, PeetMail says so under the list and waits until you press **Connect again**. Your messages stay on this PC. To disconnect, press the unplug button beside your number.

The part of PeetMail that talks to Signal is a program of its own, built on Signal's library and [mautrix-signal](https://github.com/mautrix/signal). It's free software under the GNU AGPL, version 3. Its source is in the `signal-helper` folder of [PeetMail's](https://github.com/billpeet/PeetMail/tags): pick your version there (**Settings → Updates** shows it).

## New messages from Teams

Microsoft doesn't allow an app like this to keep checking Teams for new messages. By itself, PeetMail checks when you open the chat window, come back to it, open a chat, or press **Ctrl+R**.

With [settings sync](sync.md) on, messages show as they arrive, and so do edits and reactions. Microsoft tells your sync server that a chat has something new, and the server tells PeetMail. The server has to be up to date, and reachable from the internet. The dot on the refresh button is green while this works. If it can't, PeetMail says why under the list of chats and carries on as it does without a server.

Your sync server hears which chats have something new, and when. It doesn't hear what anyone wrote, and it stores none of it.

## Notifications

PeetMail tells you about new messages (from Teams, if settings sync is on) even with the chat window closed, as long as PeetMail is running. Click a notification to open the chat window. PeetMail stays quiet while you're using that window. Messages that came while PeetMail was closed aren't announced, but they're there when you open the window.

Press **m** to mute a chat. You then only hear from it when someone names you. This is separate from muting in Teams, which PeetMail can't see. Muting a chat in WhatsApp on your phone mutes it here too, but not the other way around.

To turn all chat notifications off, use **Settings → Notifications & startup**. If Teams, WhatsApp or Signal is running too, you'll be told twice unless you turn one of the two off.

## Inbox and Done

Chats work like your mail. **Inbox** holds the ones you haven't dealt with. Press **e** when you're finished with one and it moves to **Done**, where it stays until somebody else writes in it. The first time, chats you've read and answered, and read ones more than a week old, start in Done.

A chat you answer stays in the inbox until you press **e**. To do both at once, send with **Ctrl+Enter**. Marking a chat done also marks it read in Teams, WhatsApp or Signal, but Done itself is only in PeetMail on this PC. Chats you archive on your phone go to Done here.

Press **h** to snooze a chat instead. It waits in Done and comes back on top of the inbox at the time you pick, or sooner if somebody writes in it. PeetMail reminds you when its time comes, with or without a sync server.

## Finding things

Press **/** or **Ctrl+K** and type. You get chats from every account you haven't hidden, people (in your organisation, or in WhatsApp's or Signal's contacts), messages, and commands. Choosing a message opens its chat at that place. Search covers the messages kept on this PC: the chats you've opened, and those in your inbox. For anything older, search in Teams. In WhatsApp and Signal it covers everything PeetMail has received.

A **New** line in a chat shows where you'd read to. If something new arrives while you're reading further up, the round arrow gets a dot. Press **G** to go to the latest message.

## Keys

| Keys | |
|---|---|
| **j** / **k** | Next / previous chat |
| **Enter** | Open the chat; again to start writing |
| **e** | Done; in Done, back to the inbox |
| **h** | Snooze |
| **m** | Mute, or hear from it again |
| **u** | Mark read / unread |
| **z** | Undo |
| **Tab**, or **g i** / **g e** | Switch between Inbox and Done |
| **/** or **Ctrl+K** | Search, or run a command |
| **a** | Show one account at a time, then all |
| **c** | New chat, with one person or (in Teams) a group |
| **Ctrl+R** | Check for new messages |
| **r** | Write a message |
| **K** / **J** | Select the message above / below |
| **PageUp** / **PageDown** | Scroll |
| **G** | Go to the latest message |
| **q** | Reply with a quote |
| **+**, then **1** to **6** | React |
| **E** / **#** | Edit / delete your message |
| **Esc** | Close the chat |
| **?** | All the keys |

While you're writing, **Enter** sends, **Ctrl+Enter** sends and marks the chat done, **Shift+Enter** starts a new line, **@** names someone in a group, **↑** in an empty box edits your last message, and **Esc** leaves the box so the keys above work. Paste a picture or drop one on the box to send it, up to 3 MB in a message for Teams and 16 MB for WhatsApp and Signal.

If a message can't be sent, or the service turns it down, it stays in the chat, marked **Not sent**, with **Try again** and **Discard**. Closing the window doesn't lose it, or a message you're still writing.

## What's different in WhatsApp

- People you write to see that you've read their messages when you open the chat, as they would from your phone, unless you've turned read receipts off there. Groups always show them.
- You can change a message for 15 minutes, if it's plain text. Deleting one deletes it for everyone and can't be undone, so PeetMail asks first.
- Each person has one reaction to a message. Another takes its place.
- To write to somebody new, press **c** and type their name (each result says which account it's from), or their number with the country code (**+61…**).
- Files, voice messages and videos open in the app you use for them. The copy PeetMail makes for that is deleted with the message, so save it elsewhere if you want to keep it or change it.
- Disappearing messages disappear here too, and so does what you clear or delete on your phone.
- Calls, status updates, new groups, polls, sending files and view-once messages stay on your phone.

## What's different in Signal

- People you write to see that you've read their messages when you open the chat, unless you've turned read receipts off in Signal.
- When a message, or a change to one, doesn't reach everyone in a group, the chat says so.
- You can change a message for 24 hours, if it's plain text, and delete it for everyone in that time. That can't be undone, so PeetMail asks first.
- Each person has one reaction to a message. Another takes its place.
- To write to somebody new, press **c** and type their name, or their number with the country code (**+61…**). Some people don't let others find them by number.
- Disappearing messages disappear here too, once you've read them, and so does what you delete on your phone. Text hidden as a spoiler shows when you point at it.
- Muting or archiving a chat on your phone counts when you link it. After that, the two are separate.
- Calls, stories, new groups, polls, sending files and view-once messages stay on your phone.

## What stays in Teams

Channels, calls, sending files, who's online, and starting a chat with someone outside your organisation. **Open in Teams**, at the top right of a chat, takes you to the same chat there. Messages with formatting, pictures, names or quotes can only be edited in Teams.

## What's kept on your PC

PeetMail keeps the Teams chats you've loaded on this PC, for the same number of days as your mail, so they open straight away. Like your mail, they aren't encrypted. Signing the account out of PeetMail removes them.

WhatsApp and Signal are different: they hand each message over once, so PeetMail keeps them all until you unlink your phone and choose to delete them. They aren't encrypted either, though both apps protect them on your phone. With a [chat bridge](chat-bridge.md), your sync server has them too, encrypted so that only your PCs can read them. If you lose this PC, unlink it from your phone under **Linked devices**, so nobody can use the link.
