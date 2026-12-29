# Teams chat

PeetMail can show your Microsoft Teams chats in a window of its own. This is an early version: it reads and writes chats, and leaves the rest of Teams to Teams.

Press **3** (or the speech bubble on the left, or **Open Teams chat** on the tray icon) to open it. The first time, choose **Connect** and approve it in your browser. PeetMail asks to read and send your chats, and to look up people in your organisation. It needs a work or school account; Microsoft doesn't let apps read chats on personal ones. If Microsoft says an administrator has to approve it, ask your IT team. If you use [your own sign-in app](your-own-app.md), add the chat permission to it first.

## Seeing new messages straight away

Microsoft doesn't allow an app like this to keep checking Teams for new messages. By itself, PeetMail checks when you open the chat window, come back to it, open a chat, or press **Ctrl+R**.

With [settings sync](sync.md) on, messages show as they arrive, and so do edits and reactions. Microsoft tells your sync server that a chat has something new, and the server tells PeetMail. The server has to be up to date, and reachable from the internet. The dot on the refresh button is green while this works. If it can't, PeetMail says why under the list of chats and carries on as it does without a server.

Your sync server hears which chats have something new, and when. It doesn't hear what anyone wrote, and it stores none of it.

## Notifications

With settings sync on, PeetMail tells you about new messages even with the chat window closed, as long as PeetMail is running. Click a notification to open the chat window. PeetMail stays quiet while you're using that window. Messages that came while PeetMail was closed aren't announced, but they're there when you open the window.

Press **m** to mute a chat. You then only hear from it when someone names you. This is separate from muting in Teams, which PeetMail can't see.

To turn all chat notifications off, use **Settings → Notifications & startup**. If Teams is running too, you'll be told twice unless you turn one of the two off.

## Inbox and Done

Chats work like your mail. **Inbox** holds the ones you haven't dealt with. Press **e** when you're finished with one and it moves to **Done**, where it stays until somebody else writes in it. The first time, chats you've read and answered, and read ones more than a week old, start in Done.

A chat you answer stays in the inbox until you press **e**. To do both at once, send with **Ctrl+Enter**. Marking a chat done also marks it read in Teams, but Done itself is only in PeetMail on this PC.

Press **h** to snooze a chat instead. It waits in Done and comes back on top of the inbox at the time you pick, or sooner if somebody writes in it. PeetMail reminds you when its time comes, with or without a sync server.

## Finding things

Press **/** or **Ctrl+K** and type. You get chats, people in your organisation, messages, and commands. Choosing a message opens its chat at that place. Search covers the messages kept on this PC: the chats you've opened, and those in your inbox. For anything older, search in Teams.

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
| **c** | New chat, with one person or a group |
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

While you're writing, **Enter** sends, **Ctrl+Enter** sends and marks the chat done, **Shift+Enter** starts a new line, **@** names someone in a group, **↑** in an empty box edits your last message, and **Esc** leaves the box so the keys above work. Paste a picture or drop one on the box to send it, up to 3 MB in a message.

If a message can't be sent it stays in the chat, marked **Not sent**, with **Try again** and **Discard**. Closing the window doesn't lose it, or a message you're still writing.

## What stays in Teams

Channels, calls, sending files, who's online, and starting a chat with someone outside your organisation. **Open in Teams**, at the top right of a chat, takes you to the same chat there. Messages with formatting, pictures, names or quotes can only be edited in Teams.

## What's kept on your PC

PeetMail keeps the chats you've loaded on this PC, for the same number of days as your mail, so they open straight away. Like your mail, they aren't encrypted. Signing the account out of PeetMail removes them.
