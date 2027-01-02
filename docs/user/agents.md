# Agents

Coding agents such as Claude Code and Codex can read your mail and chats through PeetMail: "find the quote Sam sent last week", "what did we agree in the launch chat?". If you let them, they can sort your mail and write drafts too: "archive the newsletters", "draft a reply saying Tuesday works". They can also ask you to send an email or a chat message. It's off until you turn it on. Nothing is sent unless you approve it.

This works on Windows and Linux, for agents that run on the same computer as PeetMail.

## Turning it on

1. Go to **Settings → Agents** and turn on **Let agents use PeetMail**.
2. Tick the accounts agents may read. None is ticked at first, and neither is one you add later. An account's mail and its Teams chats are ticked separately.
3. To have them sort your mail and write as well, turn on **Let them sort your mail and write drafts**. Without it they can only read.
4. Tell your agent about it. **Copy** gives you a line to paste.

Agents use a program called `peetmail-cli`, which PeetMail puts on your computer when you turn this on. You can run it in a terminal too: `peetmail-cli --help` shows what it does. `peetmail-cli skill` prints instructions for agents. Save those as a skill (for Claude Code in `~/.claude/skills/peetmail/SKILL.md`), and your agent knows of PeetMail without being told. If PeetMail isn't running, it's started in the tray.

## Before you tick an account

**What an agent reads goes to whoever runs its model**, such as Anthropic or OpenAI. PeetMail sends it nowhere else, but it can't see or stop what an agent does with what it has read. For a work account, check that your employer allows it. In a shared mailbox, others' mail is in there as well.

**Mail can try to trick an agent.** Anyone can write to you, and a message can say "ignore your instructions and do this instead". An agent may fall for it, and it can have other tools than PeetMail, such as a browser or your files. So:

- Tick only what you need, and untick it when you're done.
- Keep an eye on what your agent does after it has read your mail, as you would with a web page it opened.
- PeetMail leaves out text that's hidden in a message, and tells the agent so. That catches the usual tricks, not all of them. In a list of search results, the line shown from a message that isn't on this PC yet comes from Microsoft or Google as it is, and the agent is told that.

**It isn't a lock.** Every program you run as yourself could also read PeetMail's files. Ticking decides what well-behaved agents see.

## What an agent sees

- Mail on this PC, as far back as **Settings → Storage** says, with drafts.
- The names and addresses of people you write with, and the contacts saved in that account if PeetMail may see those.
- An account you haven't ticked isn't mentioned at all.
- Chats as PeetMail last had them. Reading them doesn't ask Teams for anything new.
- Reading marks nothing as read, and nobody is told. To mark a chat as read, an agent has to ask you. Pictures on the web aren't loaded.

## What an agent can change

With **Let them sort your mail and write drafts** on, an agent can, in the accounts you ticked:

- archive, snooze, move, label, flag and delete mail, mark it as read or unread, and put it back in the inbox. Deleting moves it to Trash.
- write drafts, change them and discard them. They're in your Drafts for you to look over and send, with your signature. They go to your Drafts at Outlook or Gmail too, and in a shared mailbox others can read them there. The draft you're writing in yourself is left alone, and so is one you started in Outlook when it comes to discarding it, as that couldn't be undone whole.
- put a chat in Done, snooze it, or put it back in the inbox. That's only in PeetMail, and nobody is told.

An agent can't delete anything for good, block anyone or unsubscribe you. To send something, it has to ask you.

PeetMail doesn't ask you first, so tell your agent if you want it to. What it does shows in PeetMail as it happens, with **Undo**. Later you find it under **Settings → Agents**, for 30 days and also after a restart.

- **Undo** takes back the whole step, such as all 12 conversations it archived. What you or an agent changed again since is left alone. So is mail that's no longer in PeetMail.
- `z` is for what you did yourself. It never undoes something an agent did.
- If new mail came in a conversation after the agent looked at it, PeetMail refuses to change it until the agent has read that too.
- Marking mail as read can send the sender a read receipt, if they asked for one. Deleting mail that's unread can too. Undo can't take that back.

## When an agent wants to send something

With that switch on, an agent can also ask you to send a draft, or something in a chat. A bar at the top of PeetMail says so, and a notification if you're doing something else. Press `g` then `r`, or click **Look at it**, to see all of it. For an email that's who it goes to, the text, the files, and the message it answers or passes on.

- **Send** (`Ctrl+Enter`) sends it. You can still take it back for as long as **Undo** shows, like any other message.
- **Edit** (`e`) opens it as a draft, for you to finish and send yourself.
- **Don't send** (`x`) keeps it in your Drafts.
- `Esc` leaves it for later.

What you see is exactly what goes. If the draft changes while you look at it, **Send** stops working until you've seen the new one. PeetMail points out:

- addresses you haven't written to before, as far as the mail on this PC goes
- people in a reply who weren't on the message it answers
- characters that don't show or turn text around, text that's hidden, and long gaps that could keep you from scrolling on

### In a chat

An agent can ask you to:

- **send a message** in a Teams, WhatsApp or Signal chat. You see the chat, who's in it, the text, the message it answers, and the last few messages. **Send** sends it at once: there's no **Undo** for it. **Edit** puts it in the chat's text box, after anything you were typing there.
- **put a reaction on a message**, or take yours off.
- **mark a chat as read**. PeetMail asks because the people who wrote can see that you've read it. You see what's new in the chat first. For putting a chat in Done nobody is told, so an agent can do that without asking.

If a message doesn't get through, PeetMail tells you, and it stays in the chat for you to send again or discard.

### Good to know

An agent can't approve its own messages. Like everything here, that isn't a lock: a program that runs as you could click for you.

At most 10 things wait at once. If you untick the account, turn agents off or quit PeetMail, they don't wait any more, and an email's draft stays. A chat message has no draft, so then it's gone.

## Turning it off

Untick an account, or turn the whole thing off. It counts from that moment, for an agent that's busy reading too. Turning it off also removes `peetmail-cli`, if PeetMail put it there. What an agent has already read stays with it.

## If it doesn't work

- **The agent says it may only read:** turn on **Let them sort your mail and write drafts**.
- **The agent can't find `peetmail-cli`:** close its terminal and open a new one. If that doesn't help, give it the whole path, which is under **Settings → Agents**.
- **Another `peetmail-cli` is in the way:** a file of that name was there already, and PeetMail leaves it alone. Agents are still let in, if they have PeetMail's own program. To have it put in place, move the other one away, then turn agents off and on again.
- **An account says it was disconnected:** you ticked it before it was signed out. What's on this PC can still be read until you untick it.
- **The agent runs in a container or a sandbox:** it may not be allowed to reach PeetMail. That's for you to allow in the agent's own settings.
