package main

import (
	"context"
	"database/sql"
	"encoding/hex"
	"errors"
	"net/url"
	"path/filepath"

	_ "github.com/ncruces/go-sqlite3/driver"
	_ "github.com/ncruces/go-sqlite3/vfs/adiantum"
	"github.com/rs/zerolog"
	"go.mau.fi/util/dbutil"

	"go.mau.fi/mautrix-signal/pkg/signalmeow/store"
)

// The session: this device's keys, and messages PeetMail hasn't confirmed yet. The whole file
// is encrypted with a key only PeetMail has.
func openStore(ctx context.Context, path string, key []byte, log zerolog.Logger) (*session, error) {
	if len(key) != 32 {
		return nil, errors.New("the key must be 32 bytes")
	}
	q := url.Values{"vfs": {"adiantum"}, "_txlock": {"immediate"}}
	// The key comes before anything that reads the file.
	q["_pragma"] = []string{"hexkey('" + hex.EncodeToString(key) + "')", "busy_timeout(10000)", "journal_mode(wal)", "synchronous(full)", "foreign_keys(on)", "temp_store(memory)", "secure_delete(on)"}
	// A # in a folder's name would cut off the rest, and with that the encryption.
	name := url.URL{Path: filepath.ToSlash(path)}
	u := url.URL{Scheme: "file", Opaque: name.EscapedPath(), RawQuery: q.Encode()}
	raw, err := sql.Open("sqlite3", u.String())
	if err != nil {
		return nil, err
	}
	raw.SetMaxOpenConns(1)
	db, err := dbutil.NewWithDB(raw, "sqlite3")
	if err != nil {
		return nil, err
	}
	s := &session{store.NewStore(db, dbutil.ZeroLogger(log)), raw}
	if err = s.Upgrade(ctx); err != nil {
		_ = raw.Close()
		return nil, err
	}
	return s, nil
}

type session struct {
	*store.Container
	raw *sql.DB
}

func (s *session) Close() error {
	return s.raw.Close()
}
