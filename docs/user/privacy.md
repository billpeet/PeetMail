# Privacy

## On your PC

PeetMail keeps a copy of your recent mail and calendar on your PC, so it's fast and works offline: message details, the bodies of messages you've opened or are likely to open, and your calendar. How much is under **Settings → Storage**. It's in `%APPDATA%\com.peetsoftware.peetmail` on Windows and `~/.local/share/com.peetsoftware.peetmail` on Linux.

Your sign-ins are stored encrypted. On Windows that's done by Windows itself (DPAPI), so only your Windows account on this PC can use them. On Linux the key is kept in your desktop's keyring (GNOME Keyring, KWallet or KeePassXC), which unlocks when you log in; on a desktop without one, the key is in a file in PeetMail's data folder that only your user can read. PeetMail never sees your password: you sign in on Microsoft's or Google's own page.

On Windows, uninstalling keeps your data unless you tick **Delete the application data** in the uninstaller. On Linux, deleting the AppImage leaves your data; delete the folder above to remove it. If you let [agents](agents.md) in, turn that off first, or delete `~/.local/bin/peetmail-cli` too.

## What it asks Microsoft and Google for

- **Microsoft**: read and change your mail, send mail as you, read and change your calendar, and your name and address. Room suggestions may ask to see your organisation's directory; your administrator can allow the room list. When you plan a meeting with guests, it's asked when they and the room are busy; the answer isn't kept. If you connect [Teams](chat.md), read and send your chats, and look up people in your organisation; the ones you load are kept on your PC like mail, and removed when you sign the account out. If you allow [address suggestions](getting-started.md) from them, read your saved contacts, which are copied to your PC and removed when you sign the account out, and search your organisation's directory for the names you type. If you add a [shared mailbox](getting-started.md), read and change the mail in the ones you've been given and send from them; PeetMail opens only those you add. With [settings sync](sync.md) on, Microsoft tells your sync server which chats have something new, never what it says.
- **Google**: read, label and send Gmail (it can't delete mail permanently), read and change calendar events, and your name and address. If you allow address suggestions from them, read your saved contacts and the people Gmail has noted down as ones you write to, both copied to your PC, and search your organisation's directory if you have one. If you allow your other calendars, see which calendars you have. If you allow it while planning a meeting, see when your guests are busy; the answer isn't kept.

If you link [WhatsApp](chat.md), PeetMail also connects to WhatsApp as one of your linked devices. It receives the messages your phone sends it and new ones as they arrive, and keeps them on this PC until you delete them. They aren't encrypted there; the keys that identify the link are. WhatsApp sees PeetMail on your list of linked devices.

If you link [Signal](chat.md), the same goes for Signal: PeetMail becomes one of your linked devices, and keeps your messages on this PC, unencrypted, until you delete them. When you start a chat with a number you typed, PeetMail asks Signal who has it, in a way that keeps the number from Signal itself.

If you use a [chat bridge](chat-bridge.md), that runs on your own server and connects to Signal in PeetMail's place. Your messages, and pictures in them, are then on your sync server as well, encrypted with a key that only your PCs have. The server can see when messages come and how large they are, not what's in them or who they're from.

PeetMail talks to Microsoft, Google, WhatsApp and Signal directly. Your mail and messages never pass through anyone else's servers. The exceptions are things you ask for: letting an [agent](agents.md) read them, loading a message's pictures (**i**), and unsubscribing from a mailing list (**U**), which sends that list a request.

## Agents

Coding agents on your PC can read mail, saved contacts and chats through PeetMail if you turn that on under **Settings → Agents**, and only in the accounts you tick there. If you let them sort your mail and write drafts too, PeetMail keeps a list of what they changed on this PC for 30 days, with the drafts as they were, so that you can undo it. It's off at first. What an agent reads goes to whoever runs its model, such as Anthropic or OpenAI, and what happens to it there is between you and them. PeetMail sends them nothing itself. See [Agents](agents.md).

## What it sends to help fix problems

Both are on unless you turn them off under **Settings → Privacy**.

- **Crash reports** go to the developers when PeetMail crashes or hits an error: what went wrong, where in PeetMail's code, the version, and the last few lines of PeetMail's own log.
- **Usage and performance data**: how long things take and how often they fail. For example how long a sync, a search or a keyboard shortcut took, whether a request to Microsoft failed, and how much memory PeetMail uses.

What's **never** included: your mail, its subjects, your chats, the people you write to or hear from, your name and address, what you search for, and your passwords or sign-in tokens. PeetMail removes anything like an address, name or token from error messages before sending, and searches are reported only as "two words and one filter".

Reports carry an **install ID**: a random number made when PeetMail was installed, which says which install a report came from but not who you are. It's under **Settings → Privacy**; quote it if you report a problem, so the developers can find your reports.

Turning crash reports off stops them straight away. Turning usage data off stops it straight away; turning it back on takes effect the next time PeetMail starts.
