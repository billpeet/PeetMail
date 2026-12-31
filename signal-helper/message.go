package main

import (
	"encoding/base64"
	"encoding/hex"
	"strings"

	"github.com/google/uuid"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/mautrix-signal/pkg/libsignalgo"
	"go.mau.fi/mautrix-signal/pkg/signalmeow"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/signalpb"
)

// Message is what PeetMail hears of anything that happens in a chat. Exactly one of the
// pointers is set. People and chats go by an id with what it is behind the @: "…@signal" for
// an account, "…@pni" for somebody known only by their number, "…@group".
//
// PeetMail's side of this is src-tauri/src/chat/signal/wire.rs: change them together.
type Message struct {
	Chat string `json:"chat"`
	From string `json:"from"`
	// When it was sent, in milliseconds. With who sent it, that's what names a message.
	At uint64 `json:"at"`

	Said   *Said    `json:"said,omitempty"`
	Edit   *Edit    `json:"edit,omitempty"`
	React  *React   `json:"react,omitempty"`
	Delete *Target  `json:"delete,omitempty"`
	Timer  *Timer   `json:"timer,omitempty"`
	Group  *Changed `json:"group,omitempty"`
	// "in", "out", "video" (out) or "group".
	Call string `json:"call,omitempty"`
	// Deleted before it got here (history only).
	Gone bool `json:"gone,omitempty"`

	// History only.
	Reactions []Reaction `json:"reactions,omitempty"`
	Edited    bool       `json:"edited,omitempty"`
	// The times its later versions went by; At is that of the first.
	Versions []uint64 `json:"versions,omitempty"`
	Unread   bool     `json:"unread,omitempty"`
	// When its time began to run.
	Began uint64 `json:"began,omitempty"`
}

type Said struct {
	Text   string  `json:"text,omitempty"`
	Ranges []Range `json:"ranges,omitempty"`
	Files  []File  `json:"files,omitempty"`
	Quote  *Quote  `json:"quote,omitempty"`
	Cards  []Card  `json:"cards,omitempty"`
	Poll   *Poll   `json:"poll,omitempty"`
	Once   bool    `json:"once,omitempty"`
	// Something this program can't take apart.
	Other bool `json:"other,omitempty"`
	// The rest of a long text couldn't be fetched.
	Cut bool `json:"cut,omitempty"`
	// It disappears so many seconds after it's read.
	Timer
}

type Timer struct {
	Lasts   uint32 `json:"lasts,omitempty"`
	Version uint32 `json:"version,omitempty"`
}

// Range is about part of a text, counted in UTF-16 units. Style is a letter: b, i, s(truck),
// m(onospace) or h(idden). Who is somebody mentioned.
type Range struct {
	Start  uint32 `json:"start"`
	Length uint32 `json:"length"`
	Style  string `json:"style,omitempty"`
	Who    string `json:"who,omitempty"`
}

type File struct {
	// Where it is and the key to it: an AttachmentPointer. Empty when the phone no longer
	// knows where to get it.
	Pointer []byte `json:"pointer,omitempty"`
	// Of the file itself, for those from the history that have no other check.
	Hash []byte `json:"hash,omitempty"`
	// "image", "gif", "video", "audio", "voice", "sticker" or "file".
	Kind    string `json:"kind"`
	Type    string `json:"type,omitempty"`
	Name    string `json:"name,omitempty"`
	Width   uint32 `json:"width,omitempty"`
	Height  uint32 `json:"height,omitempty"`
	Seconds uint32 `json:"seconds,omitempty"`
	Size    uint32 `json:"size,omitempty"`
}

type Quote struct {
	From   string  `json:"from"`
	At     uint64  `json:"at"`
	Text   string  `json:"text,omitempty"`
	Ranges []Range `json:"ranges,omitempty"`
	// What kind of file it had, when it had no words.
	Kind string `json:"kind,omitempty"`
}

type Card struct {
	Name    string   `json:"name"`
	Numbers []string `json:"numbers,omitempty"`
}

type Poll struct {
	Question string   `json:"question"`
	Options  []string `json:"options"`
}

type Target struct {
	From string `json:"from"`
	At   uint64 `json:"at"`
	// By an administrator of the group.
	Admin bool `json:"admin,omitempty"`
}

type Edit struct {
	At  uint64 `json:"at"`
	New Said   `json:"new"`
}

type React struct {
	Target
	Emoji  string `json:"emoji"`
	Remove bool   `json:"remove,omitempty"`
}

type Reaction struct {
	From  string `json:"from"`
	Emoji string `json:"emoji"`
	At    uint64 `json:"at"`
}

// Changed is what was done to a group.
type Changed struct {
	Title   *string  `json:"title,omitempty"`
	Added   []string `json:"added,omitempty"`
	Removed []string `json:"removed,omitempty"`
	Lasts   *uint32  `json:"lasts,omitempty"`
}

// Group is what a group is like now.
type Group struct {
	ID      string   `json:"id"`
	Title   string   `json:"title"`
	Members []string `json:"members"`
	Lasts   uint32   `json:"lasts"`
}

// Person is what somebody is called.
type Person struct {
	ID string `json:"id"`
	// As the phone has them, or a nickname given there.
	Name string `json:"name,omitempty"`
	// As they call themselves.
	Profile string `json:"profile,omitempty"`
	Number  string `json:"number,omitempty"`
}

func aciOf(id uuid.UUID) string {
	return id.String() + "@signal"
}

func serviceID(id libsignalgo.ServiceID) string {
	if id.Type == libsignalgo.ServiceIDTypePNI {
		return id.UUID.String() + "@pni"
	}
	return aciOf(id.UUID)
}

func groupID(raw []byte) string {
	return hex.EncodeToString(raw) + "@group"
}

// chatID is for the ids signalmeow gives chats: somebody's service id, or base64 of a group's.
func chatID(id string) string {
	if who, err := libsignalgo.ServiceIDFromString(id); err == nil {
		return serviceID(who)
	}
	raw, err := base64.StdEncoding.DecodeString(id)
	if err != nil || len(raw) != libsignalgo.GroupIdentifierLength {
		return ""
	}
	return groupID(raw)
}

// parsed is the other way: one of the two is set.
func parsed(id string) (who libsignalgo.ServiceID, group string, ok bool) {
	name, kind, _ := strings.Cut(id, "@")
	switch kind {
	case "group":
		raw, err := hex.DecodeString(name)
		return who, base64.StdEncoding.EncodeToString(raw), err == nil && len(raw) == libsignalgo.GroupIdentifierLength
	case "signal", "pni":
		u, err := uuid.Parse(name)
		if kind == "pni" {
			return libsignalgo.NewPNIServiceID(u), "", err == nil
		}
		return libsignalgo.NewACIServiceID(u), "", err == nil
	}
	return who, "", false
}

const longText = "text/x-signal-plain"

// said is what a message says. The attachment with the rest of a long text is returned apart.
func said(m *signalpb.DataMessage) (*Said, *signalpb.AttachmentPointer) {
	s := &Said{
		Text: m.GetBody(), Ranges: ranges(m.GetBodyRanges()), Once: m.GetIsViewOnce(),
		Timer: Timer{m.GetExpireTimer(), m.GetExpireTimerVersion()},
	}
	if s.Once {
		// It's for the phone to show, once.
		return &Said{Once: true, Timer: s.Timer}, nil
	}
	var rest *signalpb.AttachmentPointer
	for _, a := range m.GetAttachments() {
		if a.GetContentType() == longText {
			rest = a
			continue
		}
		s.Files = append(s.Files, file(a, ""))
	}
	if st := m.GetSticker(); st != nil && st.Data != nil {
		s.Files = append(s.Files, file(st.Data, "sticker"))
	}
	if q := m.GetQuote(); q != nil {
		who, _ := signalmeow.ParseStringOrBinaryUUID(q.GetAuthorAci(), q.GetAuthorAciBinary())
		s.Quote = &Quote{From: aciOf(who), At: q.GetId(), Text: q.GetText(), Ranges: ranges(q.GetBodyRanges())}
		if len(q.GetAttachments()) > 0 {
			s.Quote.Kind = kindOf(q.GetAttachments()[0].GetContentType(), 0)
		}
	}
	for _, c := range m.GetContact() {
		s.Cards = append(s.Cards, card(c))
	}
	if p := m.GetPollCreate(); p != nil {
		s.Poll = &Poll{p.GetQuestion(), p.GetOptions()}
	}
	if m.GetPayment() != nil || m.GetGiftBadge() != nil || m.GetRequiredProtocolVersion() > uint32(signalpb.DataMessage_CURRENT) {
		s.Other = true
	}
	return s, rest
}

func (s *Said) empty() bool {
	return s.Text == "" && len(s.Files) == 0 && len(s.Cards) == 0 && s.Poll == nil && !s.Once && !s.Other
}

func ranges(all []*signalpb.BodyRange) []Range {
	var out []Range
	for _, r := range all {
		one := Range{Start: r.GetStart(), Length: r.GetLength(), Style: style(int32(r.GetStyle()))}
		who, err := signalmeow.ParseStringOrBinaryUUID(r.GetMentionAci(), r.GetMentionAciBinary())
		if err == nil && who != uuid.Nil {
			one.Who = aciOf(who)
		}
		if one.Style != "" || one.Who != "" {
			out = append(out, one)
		}
	}
	return out
}

// The numbers are the same in live messages and the history.
var styles = map[int32]string{1: "b", 2: "i", 3: "h", 4: "s", 5: "m"}

func style(n int32) string {
	return styles[n]
}

func styleNumber(letter string) int32 {
	for n, l := range styles {
		if l == letter {
			return n
		}
	}
	return 0
}

func kindOf(mime string, flags uint32) string {
	switch {
	case flags&uint32(signalpb.AttachmentPointer_VOICE_MESSAGE) != 0:
		return "voice"
	case strings.HasPrefix(mime, "video/") && flags&uint32(signalpb.AttachmentPointer_GIF) != 0:
		return "gif"
	case mime == "image/jpeg", mime == "image/png", mime == "image/gif", mime == "image/webp":
		return "image"
	case strings.HasPrefix(mime, "video/"):
		return "video"
	case strings.HasPrefix(mime, "audio/"):
		return "audio"
	}
	return "file"
}

func file(a *signalpb.AttachmentPointer, kind string) File {
	if kind == "" {
		kind = kindOf(a.GetContentType(), a.GetFlags())
	}
	f := File{Kind: kind, Type: a.GetContentType(), Name: a.GetFileName(), Width: a.GetWidth(), Height: a.GetHeight(), Seconds: uint32(a.GetAudioDurationSeconds()), Size: a.GetSize()}
	if a.GetCdnKey() == "" && a.GetCdnId() == 0 {
		return f
	}
	// Only what fetching it takes.
	small := &signalpb.AttachmentPointer{AttachmentIdentifier: a.AttachmentIdentifier, Key: a.Key, Digest: a.Digest, Size: a.Size, CdnNumber: a.CdnNumber}
	f.Pointer, _ = proto.Marshal(small)
	return f
}

func card(c *signalpb.DataMessage_Contact) Card {
	n := c.GetName()
	out := Card{Name: words(n.GetNickname())}
	if out.Name == "" {
		out.Name = words(n.GetPrefix(), n.GetGivenName(), n.GetMiddleName(), n.GetFamilyName(), n.GetSuffix())
	}
	if out.Name == "" {
		out.Name = c.GetOrganization()
	}
	for _, p := range c.GetNumber() {
		out.Numbers = append(out.Numbers, p.GetValue())
	}
	return out
}

func words(all ...string) string {
	return strings.Join(strings.Fields(strings.Join(all, " ")), " ")
}

// read turns something that came in a chat into what PeetMail is told; nil when it's of no
// use there. The second is the rest of a long text, to be fetched.
func read(chat string, sender uuid.UUID, m *signalpb.DataMessage) (*Message, *signalpb.AttachmentPointer) {
	out := &Message{Chat: chat, From: aciOf(sender), At: m.GetTimestamp()}
	switch {
	case m.GetReaction() != nil:
		r := m.GetReaction()
		author, err := signalmeow.ParseStringOrBinaryUUID(r.GetTargetAuthorAci(), r.GetTargetAuthorAciBinary())
		if err != nil {
			return nil, nil
		}
		out.React = &React{Target{From: aciOf(author), At: r.GetTargetSentTimestamp()}, r.GetEmoji(), r.GetRemove()}
	case m.GetDelete() != nil:
		out.Delete = &Target{From: out.From, At: m.GetDelete().GetTargetSentTimestamp()}
	case m.GetAdminDelete() != nil:
		// Only a group has administrators.
		author, err := uuid.FromBytes(m.GetAdminDelete().GetTargetAuthorAciBinary())
		if err != nil || !strings.HasSuffix(chat, "@group") {
			return nil, nil
		}
		out.Delete = &Target{From: aciOf(author), At: m.GetAdminDelete().GetTargetSentTimestamp(), Admin: true}
	case m.GetFlags()&uint32(signalpb.DataMessage_EXPIRATION_TIMER_UPDATE) != 0:
		out.Timer = &Timer{m.GetExpireTimer(), m.GetExpireTimerVersion()}
	default:
		s, rest := said(m)
		// A reply to a story, a vote, a pin, somebody's new profile key: nothing to show.
		if m.GetStoryContext() != nil || (s.empty() && rest == nil) {
			return nil, nil
		}
		out.Said = s
		return out, rest
	}
	return out, nil
}
