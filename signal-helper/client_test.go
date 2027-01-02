package main

import (
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/rs/zerolog"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/mautrix-signal/pkg/libsignalgo"
	"go.mau.fi/mautrix-signal/pkg/signalmeow"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/events"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/protobuf/signalpb"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/web"
)

func TestSignalTurningItDownIsToldFromTheConnectionFailing(t *testing.T) {
	status := func(n int) error {
		return fmt.Errorf("opening: %w", web.HTTPStatusError{StatusCode: n})
	}
	for _, c := range []struct {
		err   error
		after time.Duration
		no    bool
	}{
		{status(499), 0, true},
		{status(400), refusing, true},
		{status(429), 0, false},
		{status(408), 0, false},
		{status(503), 0, false},
		{errors.New("no route"), 0, false},
		{nil, 0, false},
	} {
		if after, no := refusal(c.err); after != c.after || no != c.no {
			t.Errorf("%v: %v %v", c.err, after, no)
		}
	}
}

func TestSomethingMadeToGoWrongDoesntHoldUpTheRest(t *testing.T) {
	p, _ := talk(t)
	c := &client{pipe: p, log: zerolog.Nop()}
	// There's no client to look things up with, so this goes wrong inside.
	if !c.event(&events.ChatEvent{Info: events.MessageInfo{ChatID: sam.String(), Sender: sam}, Event: &signalpb.DataMessage{Body: proto.String("hi")}}) {
		t.Error("it would come again for ever")
	}
}

func TestAGroupIsntAskedForAgainOnAMembersWord(t *testing.T) {
	now := seen{3, time.Now()}
	if !now.known(3) || !now.known(4_294_967_295) {
		t.Error("looked up a moment ago")
	}
	before := seen{3, time.Now().Add(-2 * lookAgain)}
	if !before.known(2) || before.known(4) {
		t.Error("a later change isn't seen")
	}
}

func TestThoseWhoDidntGetItAreCounted(t *testing.T) {
	who := libsignalgo.NewACIServiceID(sam)
	res := &signalmeow.GroupMessageSendResult{FailedToSendTo: []signalmeow.FailedSendResult{
		{Recipient: who, Error: errors.New("no")},
		// Gone from Signal: nothing will ever get there.
		{Recipient: who, Error: fmt.Errorf("x: %w", signalmeow.ErrUnregisteredUser)},
	}}
	if n := unreached(res); n != 1 {
		t.Errorf("%d", n)
	}
	if n := unreached(nil); n != 0 {
		t.Errorf("%d", n)
	}
}

func TestWhatsHiddenGoesOutHidden(t *testing.T) {
	if r := (Range{Start: 1, Length: 2, Style: "h"}).wire(); r.GetStyle() != signalpb.BodyRange_SPOILER || r.GetStart() != 1 {
		t.Errorf("%v", r)
	}
	if r := (Range{Length: 1, Who: aciOf(sam)}).wire(); len(r.GetMentionAciBinary()) != 16 {
		t.Errorf("%v", r)
	}
}

func TestNothingIsWaitingWhenNothingComes(t *testing.T) {
	calm = 60 * time.Millisecond
	defer func() { calm = time.Minute }()
	p, peet := talk(t)
	c := &client{pipe: p, log: zerolog.Nop()}
	said := make(chan any, 10)
	go func() {
		for {
			v := map[string]any{}
			if peet.in.Decode(&v) != nil {
				return
			}
			said <- v["type"]
		}
	}()
	hear := func(want any) {
		t.Helper()
		select {
		case got := <-said:
			if got != want {
				t.Errorf("%v, not %v", got, want)
			}
		case <-time.After(5 * time.Second):
			t.Fatalf("never: %v", want)
		}
	}
	start := time.Now()
	c.upTo(true)
	for range 4 {
		time.Sleep(calm / 2)
		// Something that there's nothing to say about.
		c.event(&events.ReadSelf{})
	}
	hear("caughtUp")
	if time.Since(start) < 3*calm {
		t.Error("something was still coming")
	}
	// Signal says it first, or the connection goes: then it isn't said by itself.
	c.upTo(true)
	c.event(&events.QueueEmpty{})
	hear("caughtUp")
	c.upTo(true)
	c.upTo(false)
	time.Sleep(2 * calm)
	p.say(map[string]any{"type": "end"})
	hear("end")
}
