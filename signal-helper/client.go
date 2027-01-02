package main

import (
	"context"
	"encoding/hex"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/rs/zerolog"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/mautrix-signal/pkg/libsignalgo"
	"go.mau.fi/mautrix-signal/pkg/signalmeow"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/events"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/signalpb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/types"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/web"
)

const (
	// A code lasts for about a minute; a new one is asked for before that.
	codeLasts = 45 * time.Second
	codes     = 5
	// The most that may pass between the phone's yes and being linked.
	settling = 2 * time.Minute
	// Between looking up one person or group and the next, and the same group again.
	lookPause = time.Second
	lookAgain = time.Minute
	// How long Signal may turn the connection down before that's taken for an answer.
	refusing = 10 * time.Minute
	// The most a long text may weigh, in UTF-8.
	maxText = 256 * 1024
	// What fits in a message itself. The whole of a longer text goes along as a file.
	inline = 2 * 1024
)

var (
	errOffline = errors.New("not connected")
	errAsked   = errors.New("PeetMail asked for something that makes no sense")
	errNotYet  = errors.New("not known yet whether that's wanted")
)

// How long to wait before asking for the history again, when something went wrong.
var historyAgain = []time.Duration{30 * time.Second, 5 * time.Minute}

type client struct {
	pipe *pipe
	log  zerolog.Logger
	name string
	kept *session

	lock   sync.Mutex
	cli    *signalmeow.Client
	online bool
	// Runs while it's connected and nobody has said yet that nothing is waiting.
	quiet *time.Timer

	// People and groups to look up, one after another.
	look   chan func(context.Context)
	asked  sync.Map
	groups sync.Map
}

func (c *client) open(ctx context.Context, path, key, name string) (map[string]any, error) {
	raw, err := hex.DecodeString(key)
	if err != nil {
		return nil, errAsked
	}
	if c.kept, err = openStore(ctx, path, raw, c.log); err != nil {
		return nil, err
	}
	c.name, c.look = name, make(chan func(context.Context), 4096)
	go func() {
		for f := range c.look {
			_ = safely("a lookup", func() { f(ctx) })
			time.Sleep(lookPause)
		}
	}()
	all, err := c.kept.GetAllDevices(ctx)
	if err != nil {
		return nil, err
	}
	if len(all) == 0 {
		return map[string]any{"linked": false}, nil
	}
	c.cli = signalmeow.NewClient(all[0], c.log, c.event)
	return c.who(), nil
}

func (c *client) who() map[string]any {
	d := c.cli.Store
	who := map[string]any{"linked": true, "aci": aciOf(d.ACI), "number": d.Number}
	if d.PNI != uuid.Nil {
		who["pni"] = serviceID(d.PNIServiceID())
	}
	return who
}

// link shows codes until one is scanned, then says who scanned it and connects.
func (c *client) link(ctx context.Context) {
	fail := func(why string, err error) {
		if err != nil {
			complain("linking", err)
		}
		c.pipe.say(map[string]any{"type": "failed", "why": why})
	}
	for range codes {
		again, err := c.linkOnce(ctx)
		if err != nil {
			fail(code(err), err)
			return
		}
		if again {
			continue
		}
		all, err := c.kept.GetAllDevices(ctx)
		if err != nil || len(all) == 0 {
			fail("other", err)
			return
		}
		c.lock.Lock()
		c.cli = signalmeow.NewClient(all[0], c.log, c.event)
		c.lock.Unlock()
		linked := c.who()
		linked["type"] = "linked"
		if !c.pipe.tell(linked) {
			return
		}
		if err = c.connect(ctx); err != nil {
			complain("connecting after linking", err)
			c.pipe.say(map[string]any{"type": "disconnected"})
		}
		return
	}
	fail("unscanned", nil)
}

func (c *client) linkOnce(ctx context.Context) (again bool, err error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	steps := signalmeow.PerformProvisioning(ctx, c.kept, c.name, true)
	late, scanned := time.After(codeLasts), false
	for {
		select {
		case <-late:
			cancel()
			for range steps {
			}
			if scanned {
				return false, errors.New("the phone said yes, and then nothing came")
			}
			return true, nil
		case s, ok := <-steps:
			if !ok {
				return false, errors.New("linking ended early")
			} else if s.Err != nil {
				return false, s.Err
			}
			switch s.State {
			case signalmeow.StateProvisioningURLReceived:
				c.pipe.say(map[string]any{"type": "code", "code": s.ProvisioningURL})
			case signalmeow.StateProvisioningProcessingResponse:
				late, scanned = time.After(settling), true
				c.pipe.say(map[string]any{"type": "scanned"})
				s.AllowContinue()
			case signalmeow.StateProvisioningDataReceived:
				return false, nil
			}
		}
	}
}

// calm is how long nothing has to come for to take it that nothing is waiting.
var calm = time.Minute

// upTo starts waiting for Signal to say that everything that was waiting has come, or stops.
// It says so once for each connection that messages come over. But there are two, and the library
// only tells when both are up again: when the other one was down, that's never said.
func (c *client) upTo(connected bool) {
	c.lock.Lock()
	defer c.lock.Unlock()
	if c.quiet != nil {
		c.quiet.Stop()
		c.quiet = nil
	}
	if connected {
		c.quiet = time.AfterFunc(calm, func() { c.pipe.say(map[string]any{"type": "caughtUp"}) })
	}
}

// stirred is for everything that comes.
func (c *client) stirred() {
	c.lock.Lock()
	defer c.lock.Unlock()
	if c.quiet != nil && c.quiet.Stop() {
		c.quiet.Reset(calm)
	}
}

func (c *client) connect(ctx context.Context) error {
	if c.cli == nil {
		return errAsked
	}
	states, err := c.cli.StartReceiveLoops(c.log.WithContext(ctx))
	if err != nil {
		return err
	}
	go func() {
		once := false
		refuse := func(err error) {
			complain("refused", err)
			c.pipe.say(map[string]any{"type": "refused"})
		}
		// Each state is only told when it changes, so being turned down again and again is silent.
		var turnedDown *time.Timer
		for s := range states {
			up := s.Event == signalmeow.SignalConnectionEventConnected
			if turnedDown != nil {
				turnedDown.Stop()
			}
			c.lock.Lock()
			c.online = up
			c.lock.Unlock()
			c.upTo(up)
			switch s.Event {
			case signalmeow.SignalConnectionEventConnected:
				c.pipe.say(map[string]any{"type": "connected"})
				if !once {
					once = true
					go c.first(ctx)
				}
			case signalmeow.SignalConnectionEventLoggedOut:
				c.pipe.say(map[string]any{"type": "loggedOut"})
			case signalmeow.SignalConnectionEventFatalError:
				refuse(s.Err)
			case signalmeow.SignalConnectionEventDisconnected, signalmeow.SignalConnectionEventError:
				if after, no := refusal(s.Err); no {
					if after == 0 {
						refuse(s.Err)
						continue
					}
					turnedDown = time.AfterFunc(after, func() { refuse(s.Err) })
				}
				complain("disconnected", s.Err)
				c.pipe.say(map[string]any{"type": "disconnected"})
			}
		}
	}()
	return nil
}

// refusal says whether Signal doesn't want this program, and how long to be sure of that. The
// library underneath would keep asking for ever.
func refusal(err error) (after time.Duration, no bool) {
	var status web.HTTPStatusError
	if !errors.As(err, &status) || status.StatusCode < 400 || status.StatusCode >= 500 || status.StatusCode == 408 || status.StatusCode == 429 {
		return 0, false
	}
	if status.StatusCode == 499 {
		// Too old.
		return 0, true
	}
	return refusing, true
}

// first is what's done once per run, after connecting.
func (c *client) first(ctx context.Context) {
	ctx = c.log.WithContext(ctx)
	// Names, blocked people, and whether to send read receipts: none go out before that's known,
	// and the history can take an hour.
	c.cli.StorageSync(ctx)
	for n := 0; ; n++ {
		err := c.history(ctx)
		if err == nil || ctx.Err() != nil {
			return
		}
		complain("the history", err)
		if n == len(historyAgain) {
			break
		}
		time.Sleep(historyAgain[n])
	}
	// What didn't come is still wanted the next time this starts.
	c.pipe.say(map[string]any{"type": "history", "state": "failed"})
}

// event is called for everything that arrives, one after another. True tells Signal that it's
// safe here, so it's only true once PeetMail has it.
func (c *client) event(e events.SignalEvent) (done bool) {
	// Also once it's dealt with: PeetMail can take a while.
	c.stirred()
	defer c.stirred()
	if safely(fmt.Sprintf("something that arrived (%T)", e), func() { done = c.heard(e) }) != nil {
		// Whoever sent it can send anything. Kept, it would come back each time, and nothing after it.
		return true
	}
	return done
}

// safely keeps what others came up with, and the library didn't expect, from ending the program.
func safely(what string, do func()) (err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("it went wrong: %v", r)
			complain(what, err)
		}
	}()
	do()
	return nil
}

// keep tells PeetMail something it has to store, and returns once it has. When PeetMail is gone
// it never returns, and the program is about to end: what the user wrote on another device
// counts as received whatever `event` says of it.
func (c *client) keep(v map[string]any) bool {
	if !c.pipe.tell(v) {
		select {}
	}
	return true
}

func (c *client) heard(e events.SignalEvent) bool {
	switch e := e.(type) {
	case *events.ChatEvent:
		return c.chatted(e)
	case *events.Call:
		return c.called(e)
	case *events.DecryptionError:
		return c.keep(map[string]any{"type": "unreadable", "target": Target{From: aciOf(e.Sender), At: e.Timestamp}})
	case *events.ReadSelf:
		var all []Target
		for _, m := range e.Messages {
			if who, err := signalmeow.ParseStringOrBinaryUUID(m.GetSenderAci(), m.GetSenderAciBinary()); err == nil {
				all = append(all, Target{From: aciOf(who), At: m.GetTimestamp()})
			}
		}
		return len(all) == 0 || c.keep(map[string]any{"type": "read", "messages": all, "at": e.Timestamp})
	case *events.DeleteForMe:
		return c.removed(e)
	case *events.ContactList:
		c.people(e.Contacts)
	case *events.ACIFound:
		return c.keep(map[string]any{"type": "same", "pni": serviceID(e.PNI), "aci": serviceID(e.ACI)})
	case *events.ProfileKeyChanged:
		c.meet(e.ACI, true)
	case *events.IdentityChange:
		c.pipe.say(map[string]any{"type": "newKeys", "who": serviceID(e.ServiceID), "at": time.Now().UnixMilli()})
	case *events.LoggedOut:
		complain("logged out", e.Error)
		c.pipe.say(map[string]any{"type": "loggedOut"})
	case *events.QueueEmpty:
		c.upTo(false)
		c.pipe.say(map[string]any{"type": "caughtUp"})
	}
	return true
}

func (c *client) chatted(e *events.ChatEvent) bool {
	chat := chatID(e.Info.ChatID)
	if chat == "" {
		return true
	}
	ctx := c.log.WithContext(context.Background())
	var m *Message
	var gv2 *signalpb.GroupContextV2
	switch got := e.Event.(type) {
	case *signalpb.DataMessage:
		var rest *signalpb.AttachmentPointer
		if m, rest = read(chat, e.Info.Sender, got); rest != nil {
			c.lengthen(m.Said, rest)
		}
		if m != nil && m.Delete != nil && m.Delete.Admin && !c.administers(ctx, e.Info) {
			complain("somebody who isn't an administrator tried to delete another's message", nil)
			m = nil
		}
		if gv2 = got.GetGroupV2(); m == nil && gv2.GetGroupChange() != nil {
			m = c.regrouped(ctx, chat, e.Info.Sender, got)
		}
	case *signalpb.EditMessage:
		s, rest := said(got.GetDataMessage())
		if rest != nil {
			c.lengthen(s, rest)
		}
		m = &Message{Chat: chat, From: aciOf(e.Info.Sender), At: got.GetDataMessage().GetTimestamp(), Edit: &Edit{got.GetTargetSentTimestamp(), *s}}
	}
	if m != nil {
		c.meet(e.Info.Sender, false)
		c.keep(map[string]any{"type": "message", "message": m})
	}
	// PeetMail only has somewhere to put what a group is like once there's something in it.
	_, known := c.groups.Load(chat)
	if gv2 != nil && (known || (m != nil && (m.Said != nil || m.Group != nil))) {
		c.visit(chat, e.Info.ChatID, gv2.GetRevision())
	}
	return true
}

// administers says whether the sender runs the group. Only Signal's apps would hold themselves
// to that: anybody in the group can send anything.
func (c *client) administers(ctx context.Context, i events.MessageInfo) bool {
	// It's only told once.
	for _, wait := range []time.Duration{0, 2 * time.Second, 10 * time.Second} {
		time.Sleep(wait)
		g, _, err := c.cli.RetrieveGroupByID(ctx, types.GroupIdentifier(i.ChatID), i.GroupRevision)
		if err == nil {
			return slices.ContainsFunc(g.Members, func(m *signalmeow.GroupMember) bool {
				return m.ACI == i.Sender && m.Role == signalmeow.GroupMember_ADMINISTRATOR
			})
		}
		complain("a group's administrators", err)
	}
	return false
}

func (c *client) called(e *events.Call) bool {
	kind := ""
	switch {
	case e.Outgoing && e.IsVideo:
		kind = "video"
	case e.Outgoing:
		kind = "out"
	case !e.IsRinging:
		return true
	case chatID(e.Info.ChatID) != aciOf(e.Info.Sender):
		kind = "group"
	default:
		kind = "in"
	}
	chat := chatID(e.Info.ChatID)
	if chat == "" {
		return true
	}
	return c.keep(map[string]any{"type": "message", "message": Message{Chat: chat, From: aciOf(e.Info.Sender), At: e.Timestamp, Call: kind}})
}

// regrouped is what a group's change says was done to it; nil when it's nothing to mention.
func (c *client) regrouped(ctx context.Context, chat string, by uuid.UUID, m *signalpb.DataMessage) *Message {
	g, err := c.cli.DecryptGroupChange(ctx, m.GetGroupV2())
	if err != nil {
		complain("a group's change", err)
		return nil
	}
	done := &Changed{Title: g.ModifyTitle, Lasts: g.ModifyDisappearingMessagesDuration}
	for _, a := range g.AddMembers {
		done.Added = append(done.Added, aciOf(a.ACI))
	}
	for _, a := range g.PromotePendingMembers {
		done.Added = append(done.Added, aciOf(a.ACI))
	}
	for _, a := range g.PromotePendingPniAciMembers {
		done.Added = append(done.Added, aciOf(a.ACI))
	}
	for _, a := range g.PromoteRequestingMembers {
		done.Added = append(done.Added, aciOf(a.ACI))
	}
	for _, a := range g.DeleteMembers {
		done.Removed = append(done.Removed, aciOf(*a))
	}
	if done.Title == nil && done.Lasts == nil && len(done.Added)+len(done.Removed) == 0 {
		return nil
	}
	return &Message{Chat: chat, From: aciOf(by), At: m.GetTimestamp(), Group: done}
}

func (c *client) removed(e *events.DeleteForMe) bool {
	chat := func(i *signalpb.ConversationIdentifier) string {
		who, err := signalmeow.ParseStringOrBinaryServiceID(i.GetThreadServiceId(), i.GetThreadServiceIdBinary())
		if err == nil {
			return serviceID(who)
		}
		if raw := i.GetThreadGroupId(); len(raw) == libsignalgo.GroupIdentifierLength {
			return groupID(raw)
		}
		return ""
	}
	targets := func(all []*signalpb.AddressableMessage) []Target {
		out := []Target{}
		for _, m := range all {
			who, err := signalmeow.ParseStringOrBinaryServiceID(m.GetAuthorServiceId(), m.GetAuthorServiceIdBinary())
			if err == nil {
				out = append(out, Target{From: serviceID(who), At: m.GetSentTimestamp()})
			}
		}
		return out
	}
	ok := true
	for _, d := range e.GetMessageDeletes() {
		if id := chat(d.GetConversation()); id != "" {
			ok = ok && c.keep(map[string]any{"type": "removed", "chat": id, "messages": targets(d.GetMessages())})
		}
	}
	for _, d := range e.GetConversationDeletes() {
		// It names the last few: what came after those stays.
		recent := append(targets(d.GetMostRecentMessages()), targets(d.GetMostRecentNonExpiringMessages())...)
		if id := chat(d.GetConversation()); id != "" && len(recent) > 0 {
			ok = ok && c.keep(map[string]any{"type": "cleared", "chat": id, "messages": recent, "whole": d.GetIsFullDelete()})
		}
	}
	return ok
}

// lengthen puts the whole of a long text in place of its beginning.
func (c *client) lengthen(s *Said, rest *signalpb.AttachmentPointer) {
	ctx, cancel := context.WithTimeout(c.log.WithContext(context.Background()), 30*time.Second)
	defer cancel()
	if s == nil || s.Once {
		return
	}
	if rest.GetSize() > maxText || (rest.GetCdnKey() == "" && rest.GetCdnId() == 0) || len(rest.Digest) == 0 {
		s.Cut = true
		return
	}
	whole, err := fetch(ctx, rest, nil)
	for n := 0; n < 2 && err != nil && !errors.Is(err, signalmeow.ErrAttachmentNotFound) && ctx.Err() == nil; n++ {
		// The connection may have been away for a moment, and nothing asks for it later.
		time.Sleep(2 * time.Second)
		whole, err = fetch(ctx, rest, nil)
	}
	if err != nil || !utf8.Valid(whole) {
		complain("the rest of a long text", err)
		s.Cut = true
		return
	}
	s.Text = string(whole)
}

// fetch gets a file. What it's like is up to whoever sent it, and signalmeow doesn't expect
// all they could come up with.
func fetch(ctx context.Context, a *signalpb.AttachmentPointer, hash []byte) (data []byte, err error) {
	defer func() {
		if r := recover(); r != nil {
			data, err = nil, errors.New("a file made to go wrong")
		}
	}()
	return signalmeow.DownloadAttachmentWithPointer(ctx, a, hash, nil)
}

func person(r *types.Recipient) *Person {
	p := &Person{Name: words(r.Nickname), Profile: words(r.Profile.Name), Number: r.E164}
	switch {
	case r.ACI != uuid.Nil:
		p.ID = aciOf(r.ACI)
	case r.PNI != uuid.Nil:
		p.ID = serviceID(libsignalgo.NewPNIServiceID(r.PNI))
	default:
		return nil
	}
	if p.Name == "" {
		p.Name = words(r.ContactName)
	}
	return p
}

func (c *client) people(all []*types.Recipient) {
	var out []Person
	for _, r := range all {
		if p := person(r); p != nil && (p.Name != "" || p.Profile != "" || p.Number != "") {
			out = append(out, *p)
		}
	}
	if len(out) > 0 {
		c.pipe.tell(map[string]any{"type": "people", "people": out})
	}
}

// later looks something up in its turn. False with too many at once: it's for the next time.
func (c *client) later(f func(context.Context)) bool {
	select {
	case c.look <- f:
		return true
	default:
		return false
	}
}

// meet finds out what somebody calls themselves, once per run and when that has changed.
func (c *client) meet(who uuid.UUID, again bool) {
	if who == c.cli.Store.ACI {
		return
	}
	if _, met := c.asked.LoadOrStore(who, true); met && !again {
		return
	}
	if !c.later(func(ctx context.Context) {
		r, err := c.cli.ContactByACI(c.log.WithContext(ctx), who)
		if err != nil {
			complain("somebody's profile", err)
			c.asked.Delete(who)
			return
		}
		c.people([]*types.Recipient{r})
	}) {
		c.asked.Delete(who)
	}
}

// seen is as of which change a group is known, and when that was asked for.
type seen struct {
	revision uint32
	at       time.Time
}

// known says whether there's no need to look: what a message says of the group's revision is
// only what whoever sent it says.
func (s seen) known(revision uint32) bool {
	return s.revision >= revision || time.Since(s.at) < lookAgain
}

// visit finds out what a group is like, when that isn't known as of this revision.
func (c *client) visit(chat, id string, revision uint32) {
	if s, ok := c.groups.Load(chat); ok && s.(seen).known(revision) {
		return
	}
	c.groups.Store(chat, seen{revision, time.Now()})
	if !c.later(func(ctx context.Context) {
		g, now, err := c.group(ctx, id, revision)
		if err != nil {
			complain("a group", err)
			c.groups.Delete(chat)
			return
		}
		c.groups.Store(chat, seen{now, time.Now()})
		c.pipe.tell(map[string]any{"type": "group", "group": g})
	}) {
		c.groups.Delete(chat)
	}
}

func (c *client) group(ctx context.Context, id string, revision uint32) (*Group, uint32, error) {
	g, _, err := c.cli.RetrieveGroupByID(c.log.WithContext(ctx), types.GroupIdentifier(id), revision)
	if err != nil {
		return nil, 0, err
	}
	out := &Group{ID: chatID(id), Title: g.Title, Lasts: g.DisappearingMessagesDuration, Members: []string{}}
	for _, m := range g.Members {
		out.Members = append(out.Members, aciOf(m.ACI))
	}
	return out, g.Revision, nil
}

// ready is the client, for something that has to go out now.
func (c *client) ready() (*signalmeow.Client, error) {
	c.lock.Lock()
	defer c.lock.Unlock()
	if c.cli == nil || !c.online {
		return nil, errOffline
	}
	return c.cli, nil
}

// deliver returns how many people in a group it didn't get to, not counting those who have left
// Signal. It's an error when it got to nobody.
func (c *client) deliver(ctx context.Context, chat string, content *signalpb.Content) (missed int, err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("sending: %v", r)
		}
	}()
	cli, err := c.ready()
	if err != nil {
		return 0, err
	}
	who, group, ok := parsed(chat)
	if !ok {
		return 0, errAsked
	}
	if group != "" {
		res, err := cli.SendGroupMessage(ctx, types.GroupIdentifier(group), content)
		return unreached(res), err
	}
	if res := cli.SendMessage(ctx, who, content); !res.WasSuccessful {
		if res.Error == nil {
			return 0, errOffline
		}
		return 0, res.Error
	}
	return 0, nil
}

func unreached(res *signalmeow.GroupMessageSendResult) (n int) {
	if res == nil {
		return 0
	}
	for _, f := range res.FailedToSendTo {
		if !errors.Is(f.Error, signalmeow.ErrUnregisteredUser) {
			complain("somebody in the group", f.Error)
			n++
		}
	}
	return n
}

func (r Range) wire() *signalpb.BodyRange {
	out := &signalpb.BodyRange{Start: &r.Start, Length: &r.Length}
	if who, _, ok := parsed(r.Who); ok {
		out.AssociatedValue = &signalpb.BodyRange_MentionAciBinary{MentionAciBinary: who.UUID[:]}
	} else if r.Style != "" {
		out.AssociatedValue = &signalpb.BodyRange_Style_{Style: signalpb.BodyRange_Style(styleNumber(r.Style))}
	}
	return out
}

type picture struct {
	Data   []byte `json:"data"`
	Type   string `json:"type"`
	Width  uint32 `json:"width"`
	Height uint32 `json:"height"`
}

type outgoing struct {
	Chat   string    `json:"chat"`
	At     uint64    `json:"at"`
	Text   string    `json:"text"`
	Ranges []Range   `json:"ranges"`
	Quote  *Quote    `json:"quote"`
	Images []picture `json:"images"`
	Timer  Timer     `json:"timer"`
}

// send returns where the pictures went, to fetch them again.
func (c *client) send(ctx context.Context, o outgoing) (map[string]any, error) {
	cli, err := c.ready()
	if err != nil {
		return nil, err
	}
	m := &signalpb.DataMessage{Timestamp: &o.At}
	if err = c.write(ctx, m, o.Text, o.Ranges, o.Timer); err != nil {
		return nil, err
	}
	files := []File{}
	for _, i := range o.Images {
		a, err := cli.UploadAttachment(ctx, i.Data)
		if err != nil {
			return nil, err
		}
		a.ContentType, a.Width, a.Height = &i.Type, &i.Width, &i.Height
		m.Attachments = append(m.Attachments, a)
		files = append(files, file(a, ""))
	}
	if q := o.Quote; q != nil {
		who, _, ok := parsed(q.From)
		if !ok {
			return nil, errAsked
		}
		m.Quote = &signalpb.DataMessage_Quote{Id: &q.At, AuthorAciBinary: who.UUID[:], Text: &q.Text, Type: signalpb.DataMessage_Quote_NORMAL.Enum()}
		for _, r := range q.Ranges {
			// What was hidden stays hidden in the answer.
			m.Quote.BodyRanges = append(m.Quote.BodyRanges, r.wire())
		}
		if q.Kind != "" {
			mime := map[string]string{"image": "image/jpeg", "sticker": "image/webp", "gif": "video/mp4", "video": "video/mp4", "audio": "audio/aac", "voice": "audio/aac"}[q.Kind]
			if mime == "" {
				mime = "application/octet-stream"
			}
			m.Quote.Attachments = []*signalpb.DataMessage_Quote_QuotedAttachment{{ContentType: &mime}}
		}
	}
	missed, err := c.deliver(ctx, o.Chat, signalmeow.WrapDataMessage(m))
	return map[string]any{"files": files, "missed": missed}, err
}

func (c *client) write(ctx context.Context, m *signalpb.DataMessage, text string, ranges []Range, t Timer) error {
	if t.Lasts > 0 {
		m.ExpireTimer = &t.Lasts
	}
	if t.Version > 0 {
		m.ExpireTimerVersion = &t.Version
	}
	for _, r := range ranges {
		m.BodyRanges = append(m.BodyRanges, r.wire())
		m.RequiredProtocolVersion = proto.Uint32(uint32(signalpb.DataMessage_MENTIONS))
	}
	if text == "" {
		return nil
	}
	if len(text) > inline {
		cli, err := c.ready()
		if err != nil {
			return err
		}
		a, err := cli.UploadAttachment(ctx, []byte(text))
		if err != nil {
			return err
		}
		a.ContentType = proto.String(longText)
		m.Attachments = append(m.Attachments, a)
		text = beginning(text)
	}
	m.Body = &text
	return nil
}

// beginning is as much of a long text as fits, without half a character at the end.
func beginning(text string) string {
	cut := inline
	for !utf8.RuneStart(text[cut]) {
		cut--
	}
	return text[:cut]
}

type change struct {
	Chat   string  `json:"chat"`
	At     uint64  `json:"at"`
	Target Target  `json:"target"`
	Text   string  `json:"text"`
	Ranges []Range `json:"ranges"`
	Timer  Timer   `json:"timer"`
	Emoji  string  `json:"emoji"`
	Remove bool    `json:"remove"`
}

func (c *client) edit(ctx context.Context, e change) (int, error) {
	m := &signalpb.DataMessage{Timestamp: &e.At}
	if err := c.write(ctx, m, e.Text, e.Ranges, e.Timer); err != nil {
		return 0, err
	}
	return c.deliver(ctx, e.Chat, signalmeow.WrapEditMessage(&signalpb.EditMessage{TargetSentTimestamp: &e.Target.At, DataMessage: m}))
}

func (c *client) react(ctx context.Context, r change) (int, error) {
	who, _, ok := parsed(r.Target.From)
	if !ok {
		return 0, errAsked
	}
	return c.deliver(ctx, r.Chat, signalmeow.WrapDataMessage(&signalpb.DataMessage{
		Timestamp: &r.At, RequiredProtocolVersion: proto.Uint32(uint32(signalpb.DataMessage_REACTIONS)),
		Reaction: &signalpb.DataMessage_Reaction{Emoji: &r.Emoji, Remove: &r.Remove, TargetAuthorAciBinary: who.UUID[:], TargetSentTimestamp: &r.Target.At},
	}))
}

func (c *client) delete(ctx context.Context, d change) (int, error) {
	return c.deliver(ctx, d.Chat, signalmeow.WrapDataMessage(&signalpb.DataMessage{Timestamp: &d.At, Delete: &signalpb.DataMessage_Delete{TargetSentTimestamp: &d.Target.At}}))
}

// read tells somebody that their messages were read, unless the user has that turned off in
// Signal, and the user's other devices either way. Until it's known how they have it, nobody
// hears anything.
func (c *client) read(ctx context.Context, from string, at []uint64) error {
	cli, err := c.ready()
	if err != nil {
		return err
	}
	if cli.Store.AccountRecord == nil {
		return errNotYet
	}
	_, err = c.deliver(ctx, from, signalmeow.ReadReceptMessageForTimestamps(at))
	return err
}

// lookUp finds who has a number; nil when nobody on Signal does, or they don't want it known.
func (c *client) lookUp(ctx context.Context, number string) (*Person, error) {
	cli, err := c.ready()
	if err != nil {
		return nil, err
	}
	n, err := strconv.ParseUint(strings.TrimPrefix(number, "+"), 10, 64)
	if err != nil {
		return nil, errAsked
	}
	found, err := cli.LookupPhone(ctx, n)
	if err != nil {
		return nil, err
	}
	one, ok := found[n]
	if !ok || (one.ACI == uuid.Nil && one.PNI == uuid.Nil) {
		return nil, nil
	}
	r, err := cli.Store.RecipientStore.UpdateRecipientE164(ctx, one.ACI, one.PNI, "+"+strconv.FormatUint(n, 10))
	if err != nil {
		return nil, err
	}
	if one.ACI != uuid.Nil {
		c.meet(one.ACI, false)
	}
	return person(r), nil
}

func (c *client) download(ctx context.Context, f File) (map[string]any, error) {
	a := &signalpb.AttachmentPointer{}
	if len(f.Pointer) == 0 || proto.Unmarshal(f.Pointer, a) != nil {
		return nil, signalmeow.ErrAttachmentNotFound
	}
	data, err := fetch(ctx, a, f.Hash)
	if err != nil {
		return nil, err
	}
	return map[string]any{"data": data}, nil
}

func (c *client) unlink(ctx context.Context) error {
	cli, err := c.ready()
	if err != nil {
		return err
	}
	return cli.Unlink(ctx)
}

// code is what went wrong, for PeetMail to put into words.
func code(err error) string {
	var lookups signalmeow.ContactDiscoveryRateLimitError
	var link signalmeow.DeviceLinkError
	switch {
	case errors.Is(err, errOffline):
		return "offline"
	case errors.Is(err, errNotYet):
		return "notYet"
	case errors.Is(err, signalmeow.ErrAttachmentNotFound):
		return "gone"
	case errors.Is(err, signalmeow.ErrRateLimited) && strings.Contains(err.Error(), "returned 428"):
		// Signal wants to know that there's a person here.
		return "challenge"
	case errors.Is(err, signalmeow.ErrRateLimited), errors.As(err, &lookups):
		return "limited"
	case errors.Is(err, signalmeow.ErrUnregisteredUser):
		return "unregistered"
	case errors.As(err, &link) && link.StatusCode == 411:
		return "full"
	case errors.As(err, &link) && (link.StatusCode == 499 || link.StatusCode == 409):
		return "outdated"
	case errors.Is(err, context.DeadlineExceeded):
		return "slow"
	}
	return "other"
}
