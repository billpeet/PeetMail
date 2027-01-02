package main

import (
	"bufio"
	"encoding/json"
	"io"
	"os"
	"sync"
	"time"
)

// pipe is the line to PeetMail: a JSON object per line, both ways.
//
// From here: `{"type": …}` says something happened; with a "tell" number it's kept until
// PeetMail answers `{"ack": n}`. `{"re": n, "ok": …}` or `{"re": n, "error": code}` answers
// what PeetMail asked for with `{"id": n, "op": …}`.
type pipe struct {
	in  *bufio.Reader
	out io.Writer
	// How long to wait before telling PeetMail again what it couldn't store.
	pause time.Duration

	writing sync.Mutex
	waiting sync.Mutex
	acks    map[uint64]chan bool
	last    uint64
	over    chan struct{}
}

func newPipe(in io.Reader, out io.Writer) *pipe {
	return &pipe{in: bufio.NewReader(in), out: out, pause: 3 * time.Second, acks: map[uint64]chan bool{}, over: make(chan struct{})}
}

type asked struct {
	ID  uint64 `json:"id"`
	Op  string `json:"op"`
	Ack uint64 `json:"ack"`
	// PeetMail couldn't store it.
	Nack uint64 `json:"nack"`
	// For how many milliseconds it's still wanted, when that's less than usual: the chat bridge
	// hears late of what a PC wants.
	Within uint64 `json:"within"`
	raw    []byte
}

func (a *asked) into(v any) error {
	return json.Unmarshal(a.raw, v)
}

// listen hands over what PeetMail asks for until it hangs up.
func (p *pipe) listen(do func(*asked)) {
	defer close(p.over)
	for {
		line, err := p.in.ReadBytes('\n')
		if err != nil {
			return
		}
		a := &asked{raw: line}
		if json.Unmarshal(line, a) != nil {
			continue
		}
		if n := max(a.Ack, a.Nack); n != 0 {
			p.waiting.Lock()
			if c := p.acks[n]; c != nil {
				delete(p.acks, n)
				c <- a.Ack != 0
			}
			p.waiting.Unlock()
			continue
		}
		do(a)
	}
}

func (p *pipe) say(v map[string]any) {
	line, err := json.Marshal(v)
	if err != nil {
		complain("couldn't put something into words for PeetMail", err)
		return
	}
	p.writing.Lock()
	defer p.writing.Unlock()
	_, _ = p.out.Write(append(line, '\n'))
}

// tell says something PeetMail has to keep, and returns once it has. For as long as it can't
// (its disk is full, say) it hears it again, and Signal isn't told that it arrived. False only
// when PeetMail is gone.
func (p *pipe) tell(v map[string]any) bool {
	for {
		p.waiting.Lock()
		p.last++
		n, answer := p.last, make(chan bool, 1)
		p.acks[n] = answer
		p.waiting.Unlock()
		v["tell"] = n
		p.say(v)
		select {
		case ok := <-answer:
			if ok {
				return true
			}
		case <-p.over:
			return false
		}
		select {
		case <-time.After(p.pause):
		case <-p.over:
			return false
		}
	}
}

func (p *pipe) answer(id uint64, ok any, err error) {
	if err != nil {
		p.say(map[string]any{"re": id, "error": code(err)})
		return
	}
	p.say(map[string]any{"re": id, "ok": ok})
}

// complain goes to PeetMail's own log, by way of stderr.
func complain(what string, err error) {
	line := what
	if err != nil {
		line += ": " + err.Error()
	}
	_, _ = os.Stderr.WriteString(line + "\n")
}
