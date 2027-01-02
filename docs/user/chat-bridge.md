# Chat bridge

Signal allows five linked devices on a phone, and WhatsApp four. Each PC with PeetMail takes one, and a PC with both Windows and Linux takes two. A **chat bridge** takes one for all of them. It's a small program on a server of your own, next to your [sync server](sync.md). It's the linked device, and your PCs get their messages from it.

It's for people who already run their own sync server. Without one, nothing changes: each PC links to your phone itself, as [Chat](chat.md) describes.

## What you should know first

- **Whoever controls the bridge can read your messages.** A linked device has to open each message. So run it on a machine that's yours, and only for yourself.
- **Your sync server can't read them.** The bridge encrypts every message before it goes there, with a key that only your PCs have. The server sees when messages come and how large they are.
- **When the bridge is off, chat is off on all your PCs.** Signal and WhatsApp keep your messages meanwhile, and they arrive when it's back. Signal unlinks a device that hasn't been there for 45 days, and WhatsApp after about a month.
- **WhatsApp doesn't allow other apps to connect,** with or without a bridge, and could restrict your number: read [the risk](chat.md) first. The bridge is connected all day, where a PC isn't. Whether WhatsApp minds that more or less isn't known.
- **After the bridge restarts, it waits for one of your PCs.** It keeps its files encrypted, and the first PC that connects unlocks it. You don't have to do anything, but a PC has to be running.

## Setting it up

You need a sync server that's up to date, and [settings sync](sync.md) turned on. The sync server needs `BRIDGE_PORT` in its settings. [The server's guide](https://github.com/billpeet/peetmail/blob/master/server/README.md#a-chat-bridge) has that part, and how to run the bridge.

1. In PeetMail, go to **Settings → Chat bridge** and choose **Add a bridge**. It shows a code.
2. Put the code in the bridge's settings as `PAIRING_CODE`, and start it. Settings says when it's connected. The code is worthless after that, and can stay where it is.
3. In the chat window, choose **Link Signal** or **Link WhatsApp**, and scan the code with your phone. All your PCs get the messages your phone sends along: on Signal if you let it transfer them, on WhatsApp usually those of recent months.

Your other PCs need nothing but settings sync. Your chats show up there by themselves, older messages included. At the bottom of the chat list, **via chat bridge** under your number says that a PC gets them from the bridge.

**If a PC is already linked itself,** it stays that way until you choose **Use your chat bridge**, under your number in its chat list. It keeps the messages it has, and your phone stops listing it. If the bridge isn't linked to your phone yet, you scan a code for it first, which takes one more place among your linked devices for a moment. WhatsApp allows four, so if they're all taken, unlink one PC on your phone first. That PC goes on through the bridge by itself once that's linked, and keeps its messages. PeetMail waits with this until the PC has everything that was sent to it, so let it connect first. If your phone still lists that PC afterwards, unlink it there.

## Older WhatsApp messages

WhatsApp only sends a new linked device the messages of recent months. A PC that was linked for longer has older ones, and can add them for your other PCs.

1. Let the PC that's had WhatsApp the longest use your chat bridge, as above.
2. Under your number in its chat list, choose **Add this PC's older messages**. That shows up some ten minutes after your bridge has got your phone's messages, if this PC has more than a few that it didn't get. It's under **Settings → Chat bridge** too, which shows how far it is.

They go to your sync server encrypted, like all your messages, with the pictures this PC has. It can take a while if there are many. You can go on using PeetMail, and if you close it, it carries on the next time. Your other PCs get them once they're all there. They show up as read, and chats that only have old messages are under **Done**. **Stop** leaves it at what's been added so far.

If another PC has messages that the first one didn't, you can add those as well. Videos, voice messages and documents aren't added: they still come from WhatsApp, for as long as it has them.

## What's different with a bridge

- What you send, change, react to, delete or read on one PC shows on the others. Done, snoozed and muted chats are still each PC's own.
- Pictures are kept on your sync server as they arrive, so every PC can show them for good. Without a bridge, pictures Signal or WhatsApp no longer has can't be shown on a new PC. Other files, of up to 105 MB, come from there when you open them, for as long as it has them.
- A message that's deleted, or disappears, is removed from your sync server by the first PC that drops it. So a disappearing message stays there, encrypted, until one of your PCs runs after its time is up. Backups of your sync server keep what was in them.
- **Unlink** unlinks the bridge, for all your PCs.

## If something's wrong

**Settings → Chat bridge** says how it is, when it last started, and which PC unlocked it.

- **It isn't connected.** Look whether it's running, and at its log. PeetMail tells you when it's been away for a day.
- **It can't store messages.** Your sync server has run out of room, most likely. Signal and WhatsApp keep your messages until it has some again.
- **WhatsApp stopped it,** because it was asking too much, or your number is restricted. It stays away until you press **Connect again** in the chat window, on any PC. Check first that WhatsApp works on your phone.
- **It has lost its storage, or you moved it without.** Choose **Pair again**, give it the new code, and link your phone again. Your PCs keep their messages.
- **Someone may have broken into it.** Unlink it on your phone first, under **Settings → Linked devices**: that cuts it off at once. Then choose **Pair again**, and tick that someone may have broken in. Your PCs believe nothing the old one says from then on.
- **You lost a PC.** Do these in order, on another PC:
  1. End the lost PC's sign-in at your mail providers, such as Microsoft or Google: change the password there, or sign out your devices. Whoever can use your mail account can sign in to your sync server with it.
  2. Sign the PC out under **Settings → Sync**.
  3. Under **Settings → Chat bridge**, choose **Replace the keys**. If the bridge isn't connected, it gets them as soon as it is, so leave a PC running until then.

  Whoever has the lost PC can still read the messages that are on it, but gets nothing new and can't send as you. Your phone stays linked, and your other PCs carry on. If the lost PC was linked to your phone itself, unlink it there as well.

Never put the bridge's storage back from a backup, or the whole machine back to an older snapshot. An older copy is out of step with Signal and WhatsApp, and messages get lost. Pair it again instead.

## Keys

The few characters under **Keys** are the same on all your PCs. They change when you replace the keys or pair the bridge again. Look at them once after you add a PC. If they differ, your sync server gave that PC old keys: don't use chat there, and look at who can get into your server.
