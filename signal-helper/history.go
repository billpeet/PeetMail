package main

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"time"

	"github.com/google/uuid"

	"go.mau.fi/mautrix-signal/pkg/libsignalgo"
	"go.mau.fi/mautrix-signal/pkg/signalmeow"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/backuppb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/signalpb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/store"
)

// How many messages of a chat go to PeetMail at once.
const batch = 200

// Past is a chat from the phone's history, or with more than `batch` messages a part of one:
// the settings and `Last` count with the last.
type Past struct {
	Chat     string    `json:"chat"`
	Group    *Group    `json:"group,omitempty"`
	Messages []Message `json:"messages"`
	Archived bool      `json:"archived,omitempty"`
	Unread   bool      `json:"unread,omitempty"`
	// Milliseconds; a very late time for good.
	MutedUntil uint64 `json:"mutedUntil,omitempty"`
	Timer      Timer  `json:"timer"`
	Last       bool   `json:"last"`
	// When the last thing in the whole chat happened, as the phone had it.
	Newest uint64 `json:"newest,omitempty"`
	// Of how many chats this is which.
	Done  int `json:"done"`
	Total int `json:"total"`
}

// history gets what the phone offers after linking and hands it to PeetMail, chat by chat.
// A chat is only let go of here once PeetMail has it, so one cut short carries on next time.
func (c *client) history(ctx context.Context) error {
	if c.cli.Store.EphemeralBackupKey != nil {
		c.pipe.say(map[string]any{"type": "history", "state": "waiting"})
		meta, err := c.cli.WaitForTransfer(ctx)
		late := errors.Is(err, signalmeow.ErrTransferTimedOut)
		if err != nil && !late {
			return err
		}
		if late || meta.Error != "" {
			// Asked on the phone, and the answer was no, or none in an hour: it won't come any more.
			c.cli.Store.EphemeralBackupKey = nil
			if err = c.cli.Store.DeviceStore.PutDevice(ctx, &c.cli.Store.DeviceData); err != nil {
				return err
			}
			c.pipe.say(map[string]any{"type": "history", "state": map[bool]string{true: "unanswered", false: "none"}[late]})
			return nil
		}
		c.pipe.say(map[string]any{"type": "history", "state": "fetching"})
		if err = c.cli.FetchAndProcessTransfer(ctx, meta); err != nil {
			return err
		}
	}
	kept := c.cli.Store.BackupStore
	chats, err := kept.GetBackupChats(ctx)
	if err != nil {
		return err
	}
	if len(chats) == 0 {
		// PeetMail only lets go of the phone once it knows that it has everything.
		c.pipe.say(map[string]any{"type": "history", "state": "done"})
		return nil
	}
	b := &book{ctx: ctx, kept: kept, me: c.cli.Store.ACI, known: map[uint64]*backuppb.Recipient{}}
	// Who everybody is comes first: messages only have ids.
	contacts, err := c.cli.Store.RecipientStore.LoadAllContacts(ctx)
	if err != nil {
		return err
	}
	c.people(contacts)
	for _, chat := range chats {
		if r := b.recipient(chat.RecipientId).GetContact(); b.err != nil {
			return b.err
		} else if r != nil {
			if p := contact(r); p != nil {
				c.pipe.tell(map[string]any{"type": "people", "people": []Person{*p}})
			}
		}
	}
	// The latest first: those are what's looked at.
	slices.SortFunc(chats, func(x, y *store.BackupChat) int { return int(int64(y.LatestMessageID) - int64(x.LatestMessageID)) })
	for i, chat := range chats {
		if err = c.chat(b, chat, i+1, len(chats)); err != nil {
			return err
		}
	}
	if err = kept.ClearBackup(ctx); err != nil {
		return err
	}
	c.pipe.say(map[string]any{"type": "history", "state": "done"})
	return nil
}

func (c *client) chat(b *book, chat *store.BackupChat, n, total int) error {
	past := Past{Chat: b.chat(chat.RecipientId), Done: n, Total: total}
	if b.err != nil {
		return b.err
	} else if past.Chat == "" {
		// Signal's own announcements, a call link, a list to send stories to.
		return b.kept.DeleteBackupChat(b.ctx, chat.Id)
	}
	past.Archived, past.Unread, past.MutedUntil = chat.Archived, chat.MarkedUnread, chat.GetMuteUntilMs()
	past.Newest = chat.LatestMessageID
	past.Timer = Timer{uint32(chat.GetExpirationTimerMs() / 1000), chat.ExpireTimerVersion}
	past.Group = group(past.Chat, b.recipient(chat.RecipientId).GetGroup())

	// The newest come out first, and those too large to fit in one go leave in several.
	for {
		items, err := b.kept.GetBackupChatItems(b.ctx, chat.Id, time.Time{}, false, batch)
		if err != nil {
			return err
		}
		slices.Reverse(items)
		past.Messages, past.Last = []Message{}, len(items) < batch
		if !past.Last && items[0].DateSent != items[batch-1].DateSent {
			// More can have been sent at the very time the oldest was: that's for the next part.
			first := items[0].DateSent
			items = slices.DeleteFunc(items, func(i *backuppb.ChatItem) bool { return i.DateSent == first })
		}
		for _, item := range items {
			m, rest := b.item(past.Chat, item)
			if b.err != nil {
				// Not who wrote it, but whether that's known, isn't known: it stays for the next time.
				return b.err
			} else if m == nil {
				continue
			}
			if rest != nil {
				c.lengthen(m.Said, rest)
			}
			past.Messages = append(past.Messages, *m)
		}
		if !c.pipe.tell(map[string]any{"type": "past", "past": past}) {
			return context.Canceled
		}
		if len(items) > 0 {
			if err = b.kept.DeleteBackupChatItems(b.ctx, chat.Id, time.UnixMilli(int64(items[0].DateSent))); err != nil {
				return err
			}
		}
		if past.Last {
			return b.kept.DeleteBackupChat(b.ctx, chat.Id)
		}
	}
}

// book looks up who the numbers in the history stand for.
type book struct {
	ctx   context.Context
	kept  store.BackupStore
	me    uuid.UUID
	known map[uint64]*backuppb.Recipient
	// Looking somebody up went wrong: what was made of it since doesn't count.
	err error
}

func (b *book) recipient(id uint64) *backuppb.Recipient {
	if r, ok := b.known[id]; ok {
		return r
	}
	r, err := b.kept.GetBackupRecipient(b.ctx, id)
	if err != nil {
		b.err = errors.Join(b.err, err)
		return nil
	}
	b.known[id] = r
	return r
}

// chat is the id of the chat with somebody or in a group.
func (b *book) chat(id uint64) string {
	r := b.recipient(id)
	if g := r.GetGroup(); g != nil {
		if len(g.MasterKey) != libsignalgo.GroupMasterKeyLength {
			return ""
		}
		raw, err := libsignalgo.GroupMasterKey(g.MasterKey).GroupIdentifier()
		if err != nil {
			return ""
		}
		return groupID(raw[:])
	}
	return b.person(id)
}

func (b *book) person(id uint64) string {
	r := b.recipient(id)
	if r.GetSelf() != nil {
		return aciOf(b.me)
	}
	return contactID(r.GetContact())
}

func contactID(c *backuppb.Contact) string {
	if u, err := uuid.FromBytes(c.GetAci()); err == nil && u != uuid.Nil {
		return aciOf(u)
	}
	if u, err := uuid.FromBytes(c.GetPni()); err == nil && u != uuid.Nil {
		return serviceID(libsignalgo.NewPNIServiceID(u))
	}
	return ""
}

func contact(c *backuppb.Contact) *Person {
	id := contactID(c)
	if id == "" {
		return nil
	}
	p := &Person{ID: id, Name: words(c.GetNickname().GetGiven(), c.GetNickname().GetFamily())}
	if p.Name == "" {
		p.Name = words(c.GetSystemGivenName(), c.GetSystemFamilyName())
	}
	p.Profile = words(c.GetProfileGivenName(), c.GetProfileFamilyName())
	if n := c.GetE164(); n != 0 {
		p.Number = fmt.Sprintf("+%d", n)
	}
	return p
}

func group(id string, g *backuppb.Group) *Group {
	if g == nil || g.Snapshot == nil {
		return nil
	}
	out := &Group{ID: id, Title: g.Snapshot.GetTitle().GetTitle(), Lasts: g.Snapshot.GetDisappearingMessagesTimer().GetDisappearingMessagesDuration(), Members: []string{}}
	for _, m := range g.Snapshot.GetMembers() {
		if who, err := libsignalgo.ServiceIDFromBytes(m.GetUserId()); err == nil {
			out.Members = append(out.Members, serviceID(who))
		}
	}
	return out
}

// item is one message of the history; nil for what has nothing to show.
func (b *book) item(chat string, i *backuppb.ChatItem) (*Message, *signalpb.AttachmentPointer) {
	from := b.person(i.AuthorId)
	if from == "" || i.DateSent == 0 {
		return nil, nil
	}
	m := &Message{Chat: chat, From: from, At: i.DateSent}
	if in := i.GetIncoming(); in != nil {
		m.Unread = !in.Read
	}
	s := &Said{Timer: Timer{Lasts: uint32(i.GetExpiresInMs() / 1000)}}
	m.Said, m.Began = s, i.GetExpireStartDate()
	var rest *signalpb.AttachmentPointer
	var reactions []*backuppb.Reaction
	switch t := i.Item.(type) {
	case *backuppb.ChatItem_StandardMessage:
		st := t.StandardMessage
		reactions = st.Reactions
		s.Text, s.Ranges = st.GetText().GetBody(), pastRanges(st.GetText().GetBodyRanges())
		if st.LongText != nil {
			p, _ := pointer(st.LongText, 0)
			rest = p
		}
		for _, a := range st.Attachments {
			s.Files = append(s.Files, pastFile(a.GetPointer(), a.Flag, ""))
		}
		if q := st.Quote; q != nil {
			s.Quote = &Quote{From: b.person(q.AuthorId), At: q.GetTargetSentTimestamp(), Text: q.GetText().GetBody(), Ranges: pastRanges(q.GetText().GetBodyRanges())}
			if len(q.Attachments) > 0 {
				s.Quote.Kind = kindOf(q.Attachments[0].GetContentType(), 0)
			}
		}
	case *backuppb.ChatItem_StickerMessage:
		reactions = t.StickerMessage.Reactions
		s.Files = []File{pastFile(t.StickerMessage.GetSticker().GetData(), 0, "sticker")}
	case *backuppb.ChatItem_ContactMessage:
		reactions = t.ContactMessage.Reactions
		s.Cards = []Card{pastCard(t.ContactMessage.GetContact())}
	case *backuppb.ChatItem_Poll:
		reactions = t.Poll.Reactions
		s.Poll = &Poll{Question: t.Poll.Question}
		for _, o := range t.Poll.Options {
			s.Poll.Options = append(s.Poll.Options, o.Option)
		}
	case *backuppb.ChatItem_ViewOnceMessage:
		reactions = t.ViewOnceMessage.Reactions
		s.Once = true
	case *backuppb.ChatItem_RemoteDeletedMessage, *backuppb.ChatItem_AdminDeletedMessage:
		m.Said, m.Gone = nil, true
	case *backuppb.ChatItem_PaymentNotification, *backuppb.ChatItem_GiftBadge:
		s.Other = true
	default:
		return nil, nil
	}
	if m.Said != nil && s.empty() && rest == nil {
		return nil, nil
	}
	for _, r := range reactions {
		if who := b.person(r.AuthorId); who != "" {
			m.Reactions = append(m.Reactions, Reaction{who, r.Emoji, r.SentTimestamp})
		}
	}
	// The phone names it by its last change. Here it goes by the time it was first sent, as it
	// does when it's seen to change.
	for _, old := range i.Revisions {
		if old.DateSent == 0 {
			continue
		}
		m.Edited = true
		m.Versions = append(m.Versions, max(m.At, old.DateSent))
		m.At = min(m.At, old.DateSent)
	}
	return m, rest
}

func pastRanges(all []*backuppb.BodyRange) []Range {
	var out []Range
	for _, r := range all {
		one := Range{Start: r.Start, Length: r.Length, Style: style(int32(r.GetStyle()))}
		if who, err := uuid.FromBytes(r.GetMentionAci()); err == nil && who != uuid.Nil {
			one.Who = aciOf(who)
		}
		if one.Style != "" || one.Who != "" {
			out = append(out, one)
		}
	}
	return out
}

func pastCard(c *backuppb.ContactAttachment) Card {
	n := c.GetName()
	out := Card{Name: words(n.GetNickname())}
	if out.Name == "" {
		out.Name = words(n.GetPrefix(), n.GetGivenName(), n.GetMiddleName(), n.GetFamilyName(), n.GetSuffix())
	}
	if out.Name == "" {
		out.Name = c.GetOrganization()
	}
	for _, p := range c.GetNumber() {
		out.Numbers = append(out.Numbers, p.Value)
	}
	return out
}

// pointer is where a file from the history is, as a live message would say it. The second is
// a check on the file itself, for those that only have that.
func pointer(f *backuppb.FilePointer, flag backuppb.MessageAttachment_Flag) (*signalpb.AttachmentPointer, []byte) {
	flags := map[backuppb.MessageAttachment_Flag]signalpb.AttachmentPointer_Flags{
		backuppb.MessageAttachment_VOICE_MESSAGE: signalpb.AttachmentPointer_VOICE_MESSAGE,
		backuppb.MessageAttachment_GIF:           signalpb.AttachmentPointer_GIF,
	}
	n := uint32(flags[flag])
	a := &signalpb.AttachmentPointer{ContentType: f.ContentType, FileName: f.FileName, Width: f.Width, Height: f.Height, Flags: &n, AudioDurationSeconds: f.AudioDurationSeconds}
	l := f.GetLocatorInfo()
	if l != nil {
		a.Size = &l.Size
	}
	if l.GetTransitCdnKey() != "" {
		a.AttachmentIdentifier = &signalpb.AttachmentPointer_CdnKey{CdnKey: l.GetTransitCdnKey()}
		a.CdnNumber, a.Key, a.Digest = l.TransitCdnNumber, l.Key, l.GetEncryptedDigest()
	}
	return a, l.GetPlaintextHash()
}

func pastFile(f *backuppb.FilePointer, flag backuppb.MessageAttachment_Flag, kind string) File {
	if f == nil {
		return File{Kind: "file"}
	}
	a, hash := pointer(f, flag)
	out := file(a, kind)
	if len(a.Digest) == 0 {
		out.Hash = hash
	}
	return out
}
