package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/rs/zerolog"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/mautrix-signal/pkg/signalmeow"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/backuppb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/store"
)

var errBlind = errors.New("can't look")

type blind struct{ store.BackupStore }

func (blind) GetBackupRecipient(context.Context, uint64) (*backuppb.Recipient, error) {
	return nil, errBlind
}

// A long chat goes over in parts, and none of it twice or never, also when PeetMail closes
// halfway and starts again.
func TestTheWholeHistoryGetsThereOnceEvenWhenCutShort(t *testing.T) {
	ctx := context.Background()
	kept, err := openStore(ctx, filepath.Join(t.TempDir(), "s.db"), make([]byte, 32), zerolog.Nop())
	if err != nil {
		t.Fatal(err)
	}
	defer kept.Close()
	me := uuid.New()
	if err = kept.PutDevice(ctx, &store.DeviceData{ACI: me, PNI: uuid.New(), ACIIdentityKeyPair: identity(t), PNIIdentityKeyPair: identity(t)}); err != nil {
		t.Fatal(err)
	}
	device, err := kept.DeviceByACI(ctx, me)
	if err != nil {
		t.Fatal(err)
	}
	add := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	b := device.BackupStore
	add(b.AddBackupRecipient(ctx, &backuppb.Recipient{Id: 1, Destination: &backuppb.Recipient_Self{Self: &backuppb.Self{}}}))
	add(b.AddBackupRecipient(ctx, &backuppb.Recipient{Id: 2, Destination: &backuppb.Recipient_Contact{Contact: &backuppb.Contact{Aci: sam[:], SystemGivenName: "Sam"}}}))
	add(b.AddBackupRecipient(ctx, &backuppb.Recipient{Id: 3, Destination: &backuppb.Recipient_ReleaseNotes{ReleaseNotes: &backuppb.ReleaseNotes{}}}))
	add(b.AddBackupChat(ctx, &backuppb.Chat{Id: 1, RecipientId: 2, Archived: true, ExpirationTimerMs: proto.Uint64(60_000)}))
	add(b.AddBackupChat(ctx, &backuppb.Chat{Id: 2, RecipientId: 3}))
	const n = 2*batch + 50
	for i := range n {
		// Two at the same moment, by different people, right where one part ends.
		at, who := uint64(1000+i), uint64(2)
		if i == n-batch-1 {
			at, who = at+1, 1
		}
		add(b.AddBackupChatItem(ctx, &backuppb.ChatItem{ChatId: 1, AuthorId: who, DateSent: at, Item: &backuppb.ChatItem_StandardMessage{StandardMessage: &backuppb.StandardMessage{Text: &backuppb.Text{Body: fmt.Sprint(i)}}}}))
	}
	add(b.RecalculateChatCounts(ctx))

	seen, people := map[string]int{}, 0
	// One run of the program; it's gone after `parts` parts of the chat.
	session := func(parts int) (last map[string]any) {
		p, peet := talk(t)
		go p.listen(func(*asked) {})
		c := &client{pipe: p, log: zerolog.Nop(), kept: kept}
		c.cli = signalmeow.NewClient(device, c.log, c.event)
		done := make(chan error, 1)
		go func() { done <- c.history(ctx) }()
		for {
			v := peet.hear(t)
			switch v["type"] {
			case "people":
				people++
			case "past":
				if parts == 0 {
					_ = peet.out.Close()
					<-done
					return last
				}
				parts--
				last = v["past"].(map[string]any)
				for _, m := range last["messages"].([]any) {
					seen[m.(map[string]any)["said"].(map[string]any)["text"].(string)]++
				}
			case "history":
				if err := <-done; err != nil {
					t.Fatal(err)
				}
				return last
			}
			b, _ := json.Marshal(map[string]any{"ack": v["tell"]})
			_, _ = peet.out.Write(append(b, '\n'))
		}
	}
	session(1)
	// Nobody can be looked up for a moment: that isn't the same as nobody being there.
	whole := device.BackupStore
	device.BackupStore = blind{whole}
	c := &client{pipe: newPipe(strings.NewReader(""), io.Discard), log: zerolog.Nop(), kept: kept}
	c.cli = signalmeow.NewClient(device, c.log, c.event)
	if err = c.history(ctx); !errors.Is(err, errBlind) {
		t.Errorf("a chat went by unseen: %v", err)
	}
	device.BackupStore = whole
	last := session(-1)
	if len(seen) != n || people == 0 {
		t.Errorf("%d of %d messages, %d times names", len(seen), n, people)
	}
	for text, times := range seen {
		if times != 1 {
			t.Errorf("message %s came %d times", text, times)
		}
	}
	if last["newest"] != float64(1000+n-1) {
		t.Errorf("the last part doesn't say when the chat ended: %v", last["newest"])
	}
	if last["last"] != true || last["archived"] != true || last["timer"].(map[string]any)["lasts"] != 60.0 {
		t.Errorf("the last part has no settings: %v", last["timer"])
	}
	if left, _ := b.GetBackupChats(ctx); len(left) != 0 {
		t.Errorf("%d chats stay behind", len(left))
	}
}
