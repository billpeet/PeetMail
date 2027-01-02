package main

import (
	"bufio"
	"encoding/json"
	"io"
	"testing"
	"time"
)

// peet stands in for PeetMail at the other end.
type peet struct {
	in  *json.Decoder
	out io.WriteCloser
}

func talk(t *testing.T) (*pipe, *peet) {
	t.Helper()
	hisIn, myOut := io.Pipe()
	myIn, hisOut := io.Pipe()
	p := newPipe(hisIn, hisOut)
	p.pause = time.Millisecond
	return p, &peet{json.NewDecoder(bufio.NewReader(myIn)), myOut}
}

func (p *peet) hear(t *testing.T) map[string]any {
	t.Helper()
	v := map[string]any{}
	if err := p.in.Decode(&v); err != nil {
		t.Fatal(err)
	}
	return v
}

func TestNothingCountsAsReceivedBeforePeetMailHasIt(t *testing.T) {
	p, peet := talk(t)
	go p.listen(func(*asked) {})
	done := make(chan bool, 1)
	go func() { done <- p.tell(map[string]any{"type": "message"}) }()
	first := peet.hear(t)
	// Its disk is full: it hears it again, as something new to answer.
	_, _ = peet.out.Write([]byte(`{"nack":1}` + "\n"))
	again := peet.hear(t)
	if first["tell"] != 1.0 || again["tell"] != 2.0 || again["type"] != "message" {
		t.Fatalf("%v %v", first, again)
	}
	select {
	case <-done:
		t.Fatal("it said so before PeetMail did")
	case <-time.After(30 * time.Millisecond):
	}
	_, _ = peet.out.Write([]byte(`{"ack":2}` + "\n"))
	if !<-done {
		t.Fatal("PeetMail has it")
	}
}

func TestWhenPeetMailIsGoneNothingWasReceived(t *testing.T) {
	p, peet := talk(t)
	go p.listen(func(*asked) {})
	done := make(chan bool, 1)
	go func() { done <- p.tell(map[string]any{"type": "message"}) }()
	peet.hear(t)
	_ = peet.out.Close()
	if <-done {
		t.Fatal("nobody has it")
	}
}

func TestItOpensAndSaysWhatItCantDo(t *testing.T) {
	p, peet := talk(t)
	go run(p)
	if h := peet.hear(t); h["type"] != "hello" || h["protocol"] != 1.0 {
		t.Fatalf("%v", h)
	}
	ask := func(line string) map[string]any {
		_, _ = peet.out.Write([]byte(line + "\n"))
		return peet.hear(t)
	}
	if a := ask(`{"id":1,"op":"connect"}`); a["error"] != "other" {
		t.Errorf("before it's open: %v", a)
	}
	path, _ := json.Marshal(t.TempDir() + "/s.db")
	open := `{"id":2,"op":"open","name":"PeetMail","path":` + string(path) + `,"key":"0000000000000000000000000000000000000000000000000000000000000001"}`
	if a := ask(open); a["re"] != 2.0 || a["ok"].(map[string]any)["linked"] != false {
		t.Errorf("%v", a)
	}
	if a := ask(`{"id":3,"op":"send","chat":"x","at":1,"text":"hi"}`); a["error"] != "offline" {
		t.Errorf("not connected: %v", a)
	}
	if a := ask(`{"id":4,"op":"dance"}`); a["error"] != "other" {
		t.Errorf("%v", a)
	}
}

func TestSomethingWantedForLessLongIsGivenUpSooner(t *testing.T) {
	for within, want := range map[uint64]time.Duration{0: 110 * time.Second, 5000: 5 * time.Second, 300_000: 110 * time.Second, 1 << 63: 110 * time.Second} {
		if got := (&asked{Within: within}).most(); got != want {
			t.Errorf("%d: %v", within, got)
		}
	}
}
