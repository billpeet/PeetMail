package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/google/uuid"
	"github.com/rs/zerolog"

	"go.mau.fi/mautrix-signal/pkg/libsignalgo"
	"go.mau.fi/mautrix-signal/pkg/signalmeow/store"
)

func TestTheSessionFileIsNoUseWithoutItsKey(t *testing.T) {
	ctx := context.Background()
	path := filepath.Join(t.TempDir(), "a folder #1, 100%", "signal-1.db")
	if err := os.Mkdir(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	key := bytes.Repeat([]byte{7}, 32)
	c, err := openStore(ctx, path, key, zerolog.Nop())
	if err != nil {
		t.Fatal(err)
	}
	aci, pni := identity(t), identity(t)
	me := uuid.New()
	device := &store.DeviceData{ACI: me, PNI: uuid.New(), Number: "+61400000001", Password: "a very secret password", ACIIdentityKeyPair: aci, PNIIdentityKeyPair: pni}
	if err = c.PutDevice(ctx, device); err != nil {
		t.Fatal(err)
	}
	// While it's open too: the log beside it holds the same things.
	files, _ := filepath.Glob(path + "*")
	if len(files) < 2 {
		t.Fatalf("expected a log beside the file: %v", files)
	}
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			t.Fatal(err)
		}
		for _, plain := range []string{"SQLite format 3", "a very secret password", "+61400000001", "signalmeow_device"} {
			if bytes.Contains(b, []byte(plain)) {
				t.Errorf("%s has %q in it", filepath.Base(f), plain)
			}
		}
	}
	_ = c.Close()

	if _, err = openStore(ctx, path, bytes.Repeat([]byte{8}, 32), zerolog.Nop()); err == nil {
		t.Error("another key opens it")
	}
	again, err := openStore(ctx, path, key, zerolog.Nop())
	if err != nil {
		t.Fatal(err)
	}
	defer again.Close()
	back, err := again.DeviceByACI(ctx, me)
	if err != nil || back == nil || back.Password != device.Password {
		t.Fatalf("it doesn't come back: %v %v", back, err)
	}
}

func identity(t *testing.T) *libsignalgo.IdentityKeyPair {
	t.Helper()
	k, err := libsignalgo.GenerateIdentityKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	return k
}
