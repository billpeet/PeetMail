package main

import (
	"encoding/json"

	"github.com/rs/zerolog"
)

// brief writes down only what a line is about and what went wrong. The rest of what's in
// signalmeow's lines names people and groups.
type brief struct{}

func (brief) Write(b []byte) (int, error) {
	var line struct{ Level, Message, Error string }
	if json.Unmarshal(b, &line) == nil {
		text := line.Level + ": " + line.Message
		if line.Error != "" {
			text += ": " + line.Error
		}
		complain(text, nil)
	}
	return len(b), nil
}

// logger passes on what signalmeow warns about. Below that it writes out whole messages.
func logger() zerolog.Logger {
	return zerolog.New(brief{}).Level(zerolog.WarnLevel)
}
