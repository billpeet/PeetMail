package main

import (
	"encoding/base64"
	"encoding/json"
	"strings"
	"testing"

	"github.com/google/uuid"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/backuppb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/signalpb"
)

var (
	sam     = uuid.MustParse("00000000-0000-4000-8000-000000000002")
	kim     = uuid.MustParse("00000000-0000-4000-8000-000000000003")
	crew    = strings.Repeat("ab", 32) + "@group"
	hiThere = proto.String("hi there you")
)

func same(t *testing.T, got any, want string) {
	t.Helper()
	b, err := json.Marshal(got)
	if err != nil {
		t.Fatal(err)
	}
	if string(b) != want {
		t.Errorf("got  %s\nwant %s", b, want)
	}
}

func TestIDsGoThereAndBack(t *testing.T) {
	raw := make([]byte, 32)
	raw[0] = 0xff
	for from, want := range map[string]string{
		sam.String():                           sam.String() + "@signal",
		"PNI:" + sam.String():                  sam.String() + "@pni",
		base64.StdEncoding.EncodeToString(raw): "ff" + strings.Repeat("00", 31) + "@group",
		"nonsense":                             "",
	} {
		if got := chatID(from); got != want {
			t.Errorf("%s: %s", from, got)
		}
		who, group, ok := parsed(want)
		if ok != (want != "") || (ok && group+strings.Repeat(who.String(), btoi(group == "")) != from) {
			t.Errorf("%s doesn't come back: %v %q %v", want, who, group, ok)
		}
	}
	for _, bad := range []string{"", "@signal", "x@signal", "ab@group", sam.String(), sam.String() + "@s.whatsapp.net"} {
		if _, _, ok := parsed(bad); ok {
			t.Errorf("%q passes for an id", bad)
		}
	}
}

func btoi(b bool) int {
	if b {
		return 1
	}
	return 0
}

func TestAMessageKeepsWhatPeetMailShows(t *testing.T) {
	m, rest := read(crew, sam, &signalpb.DataMessage{
		Timestamp: proto.Uint64(5), Body: hiThere, ExpireTimer: proto.Uint32(60),
		BodyRanges: []*signalpb.BodyRange{
			{Start: proto.Uint32(0), Length: proto.Uint32(2), AssociatedValue: &signalpb.BodyRange_Style_{Style: signalpb.BodyRange_BOLD}},
			{Start: proto.Uint32(3), Length: proto.Uint32(1), AssociatedValue: &signalpb.BodyRange_MentionAciBinary{MentionAciBinary: kim[:]}},
		},
		Attachments: []*signalpb.AttachmentPointer{
			{ContentType: proto.String("image/jpeg"), Width: proto.Uint32(8), AttachmentIdentifier: &signalpb.AttachmentPointer_CdnKey{CdnKey: "k"}},
			{ContentType: proto.String("image/svg+xml"), FileName: proto.String("x.svg")},
			{ContentType: proto.String(longText)},
		},
		Quote: &signalpb.DataMessage_Quote{Id: proto.Uint64(4), AuthorAciBinary: kim[:], Text: proto.String("q")},
	})
	if rest == nil {
		t.Error("the rest of a long text got lost")
	}
	same(t, m, `{"chat":"`+crew+`","from":"`+aciOf(sam)+`","at":5,"said":{"text":"hi there you","ranges":[{"start":0,"length":2,"style":"b"},{"start":3,"length":1,"who":"`+aciOf(kim)+`"}],"files":[{"pointer":"egFr","kind":"image","type":"image/jpeg","width":8},{"kind":"file","type":"image/svg+xml","name":"x.svg"}],"quote":{"from":"`+aciOf(kim)+`","at":4,"text":"q"},"lasts":60}}`)
}

func TestWhatIsntAMessageIsToldApart(t *testing.T) {
	at := proto.Uint64(9)
	for name, c := range map[string]struct {
		chat string
		m    *signalpb.DataMessage
		want string
	}{
		"reaction":           {crew, &signalpb.DataMessage{Reaction: &signalpb.DataMessage_Reaction{Emoji: proto.String("👍"), Remove: proto.Bool(true), TargetAuthorAciBinary: kim[:], TargetSentTimestamp: at}}, `"react":{"from":"` + aciOf(kim) + `","at":9,"emoji":"👍","remove":true}`},
		"deleting one's own": {crew, &signalpb.DataMessage{Delete: &signalpb.DataMessage_Delete{TargetSentTimestamp: at}}, `"delete":{"from":"` + aciOf(sam) + `","at":9}`},
		"an administrator's": {crew, &signalpb.DataMessage{AdminDelete: &signalpb.DataMessage_AdminDelete{TargetAuthorAciBinary: kim[:], TargetSentTimestamp: at}}, `"delete":{"from":"` + aciOf(kim) + `","at":9,"admin":true}`},
		"no such thing here": {aciOf(sam), &signalpb.DataMessage{AdminDelete: &signalpb.DataMessage_AdminDelete{TargetAuthorAciBinary: kim[:], TargetSentTimestamp: at}}, ""},
		"the timer":          {crew, &signalpb.DataMessage{Flags: proto.Uint32(2), ExpireTimer: proto.Uint32(30), ExpireTimerVersion: proto.Uint32(3)}, `"timer":{"lasts":30,"version":3}`},
		"a new profile":      {crew, &signalpb.DataMessage{Flags: proto.Uint32(4), ProfileKey: make([]byte, 32)}, ""},
		"a vote":             {crew, &signalpb.DataMessage{PollVote: &signalpb.DataMessage_PollVote{}}, ""},
		"a story's answer":   {aciOf(sam), &signalpb.DataMessage{Body: hiThere, StoryContext: &signalpb.DataMessage_StoryContext{}}, ""},
		"to view once":       {crew, &signalpb.DataMessage{IsViewOnce: proto.Bool(true), Attachments: []*signalpb.AttachmentPointer{{Key: []byte("secret")}}}, `"said":{"once":true}`},
		"from the future":    {crew, &signalpb.DataMessage{RequiredProtocolVersion: proto.Uint32(99)}, `"said":{"other":true}`},
	} {
		got, _ := read(c.chat, sam, c.m)
		if got == nil || c.want == "" {
			if (got == nil) != (c.want == "") {
				t.Errorf("%s: %v", name, got)
			}
			continue
		}
		t.Run(name, func(t *testing.T) {
			same(t, got, `{"chat":"`+c.chat+`","from":"`+aciOf(sam)+`","at":0,`+c.want+`}`)
		})
	}
}

func TestTheHistorySaysTheSameAsAMessage(t *testing.T) {
	b := &book{me: kim, known: map[uint64]*backuppb.Recipient{
		1: {Destination: &backuppb.Recipient_Self{Self: &backuppb.Self{}}},
		2: {Destination: &backuppb.Recipient_Contact{Contact: &backuppb.Contact{Aci: sam[:], E164: proto.Uint64(61400000002), SystemGivenName: "Sam", SystemFamilyName: "Carter", ProfileGivenName: proto.String("sammy")}}},
		3: {Destination: &backuppb.Recipient_ReleaseNotes{ReleaseNotes: &backuppb.ReleaseNotes{}}},
	}}
	item := &backuppb.ChatItem{
		AuthorId: 2, DateSent: 7, ExpiresInMs: proto.Uint64(60_000), ExpireStartDate: proto.Uint64(8),
		DirectionalDetails: &backuppb.ChatItem_Incoming{Incoming: &backuppb.ChatItem_IncomingMessageDetails{}},
		Revisions:          []*backuppb.ChatItem{{DateSent: 5}, {DateSent: 6}},
		Item: &backuppb.ChatItem_StandardMessage{StandardMessage: &backuppb.StandardMessage{
			Text:  &backuppb.Text{Body: "hi", BodyRanges: []*backuppb.BodyRange{{Start: 0, Length: 2, AssociatedValue: &backuppb.BodyRange_Style_{Style: backuppb.BodyRange_SPOILER}}}},
			Quote: &backuppb.Quote{AuthorId: 1, TargetSentTimestamp: proto.Uint64(3), Attachments: []*backuppb.Quote_QuotedAttachment{{ContentType: proto.String("video/mp4")}}},
			Attachments: []*backuppb.MessageAttachment{{Flag: backuppb.MessageAttachment_VOICE_MESSAGE, Pointer: &backuppb.FilePointer{ContentType: proto.String("audio/aac"), LocatorInfo: &backuppb.FilePointer_LocatorInfo{
				Size: 5, TransitCdnKey: proto.String("k"), IntegrityCheck: &backuppb.FilePointer_LocatorInfo_PlaintextHash{PlaintextHash: []byte("h")}}}}},
			Reactions: []*backuppb.Reaction{{Emoji: "🎉", AuthorId: 1, SentTimestamp: 9}},
		}},
	}
	m, _ := b.item(aciOf(sam), item)
	same(t, m, `{"chat":"`+aciOf(sam)+`","from":"`+aciOf(sam)+`","at":5,"said":{"text":"hi","ranges":[{"start":0,"length":2,"style":"h"}],"files":[{"pointer":"IAV6AWs=","hash":"aA==","kind":"voice","type":"audio/aac","size":5}],"quote":{"from":"`+aciOf(kim)+`","at":3,"kind":"video"},"lasts":60},"reactions":[{"from":"`+aciOf(kim)+`","emoji":"🎉","at":9}],"edited":true,"versions":[7,6],"unread":true,"began":8}`)
	same(t, contact(b.known[2].GetContact()), `{"id":"`+aciOf(sam)+`","name":"Sam Carter","profile":"sammy","number":"+61400000002"}`)
	if b.chat(3) != "" {
		t.Error("Signal's announcements pass for a chat")
	}
	gone, _ := b.item(aciOf(sam), &backuppb.ChatItem{AuthorId: 2, DateSent: 7, Item: &backuppb.ChatItem_RemoteDeletedMessage{}})
	same(t, gone, `{"chat":"`+aciOf(sam)+`","from":"`+aciOf(sam)+`","at":7,"gone":true}`)
}

func TestALongTextIsCutBetweenCharacters(t *testing.T) {
	if got := beginning("x" + strings.Repeat("é", inline)); len(got) != inline-1 || !strings.HasSuffix(got, "é") {
		t.Errorf("%d", len(got))
	}
}
