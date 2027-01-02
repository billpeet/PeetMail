// peetmail-signal connects to Signal for PeetMail, as a linked device of the user's phone.
//
// PeetMail starts it and talks to it over stdin and stdout (pipe.go). It's a program of its
// own because Signal's library and the client around it are AGPL-3.0, and PeetMail isn't.
//
// Copyright (C) 2026 Peet Software. Licensed under the GNU AGPL, version 3: see LICENSE.
package main

import (
	"context"
	"fmt"
	"os"
	"time"

	"github.com/rs/zerolog"

	"go.mau.fi/mautrix-signal/pkg/signalmeow"
)

// What PeetMail and this program say to each other. PeetMail refuses to work with another one.
const protocol = 1

func main() {
	if len(os.Args) > 1 && os.Args[1] == "--check" {
		check()
		return
	}
	run(newPipe(os.Stdin, os.Stdout))
	// PeetMail is gone. Whatever isn't stored there Signal still has: nothing here may answer
	// for it any more, so it ends on the spot.
	os.Exit(0)
}

// check shows that the program works here, without a phone or the network.
func check() {
	dir, err := os.MkdirTemp("", "peetmail-signal")
	if err != nil {
		panic(err)
	}
	defer os.RemoveAll(dir)
	s, err := openStore(context.Background(), dir+"/check.db", make([]byte, 32), zerolog.Nop())
	if err != nil {
		panic(err)
	}
	defer s.Close()
	_ = signalmeow.NewProvisioningCipher().GetPublicKey()
	fmt.Println("OK, protocol", protocol)
}

func run(p *pipe) {
	c := &client{pipe: p, log: logger()}
	ctx := c.log.WithContext(context.Background())
	p.say(map[string]any{"type": "hello", "protocol": protocol})
	p.listen(func(a *asked) {
		// One after another where the order matters; PeetMail waits for its answer.
		if a.Op == "open" {
			var o struct{ Path, Key, Name string }
			if a.into(&o) != nil {
				p.answer(a.ID, nil, errAsked)
				return
			}
			got, err := c.open(ctx, o.Path, o.Key, o.Name)
			if err != nil {
				complain("opening", err)
			}
			p.answer(a.ID, got, err)
			return
		}
		if c.kept == nil {
			p.answer(a.ID, nil, errAsked)
			return
		}
		go func() {
			got, err := c.do(ctx, a)
			if err != nil {
				complain(a.Op, err)
			}
			p.answer(a.ID, got, err)
		}()
	})
}

// most is how long something may take.
func (a *asked) most() time.Duration {
	// Less than PeetMail waits for it (wire.rs): what it takes for failed mustn't still go out.
	const usual = 110 * time.Second
	if a.Within > 0 && a.Within < uint64(usual.Milliseconds()) {
		return time.Duration(a.Within) * time.Millisecond
	}
	return usual
}

func (c *client) do(ctx context.Context, a *asked) (any, error) {
	within, cancel := context.WithTimeout(ctx, a.most())
	defer cancel()
	switch a.Op {
	case "link":
		go c.link(ctx)
		return nil, nil
	case "connect":
		return nil, c.connect(ctx)
	case "send":
		var o outgoing
		if a.into(&o) != nil {
			return nil, errAsked
		}
		return c.send(within, o)
	case "edit", "react", "delete":
		var o change
		if a.into(&o) != nil {
			return nil, errAsked
		}
		missed, err := map[string]func(context.Context, change) (int, error){"edit": c.edit, "react": c.react, "delete": c.delete}[a.Op](within, o)
		return map[string]any{"missed": missed}, err
	case "read":
		var o struct {
			From string
			At   []uint64
		}
		if a.into(&o) != nil {
			return nil, errAsked
		}
		return nil, c.read(within, o.From, o.At)
	case "lookUp":
		var o struct{ Number string }
		if a.into(&o) != nil {
			return nil, errAsked
		}
		return c.lookUp(within, o.Number)
	case "download":
		var o struct{ File File }
		if a.into(&o) != nil {
			return nil, errAsked
		}
		return c.download(within, o.File)
	case "unlink":
		return nil, c.unlink(within)
	}
	return nil, errAsked
}
