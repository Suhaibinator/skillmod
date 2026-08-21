package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func TestUIRejectsInvalidPort(t *testing.T) {
	var stdout, stderr bytes.Buffer
	code := run(context.Background(), []string{"ui", "--port", "0", "--no-open"}, strings.NewReader(""), &stdout, &stderr)
	if code == 0 || !strings.Contains(stderr.String(), "usage: skillmod ui") {
		t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
	}
}

func TestUIReportsOccupiedPort(t *testing.T) {
	const port = 43123
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte("module example.com/project\nskillmod 1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)
	originalListen := uiListen
	uiListen = func(network, address string) (net.Listener, error) {
		if network != "tcp4" || address != fmt.Sprintf("127.0.0.1:%d", port) {
			t.Fatalf("listen called with %q %q", network, address)
		}
		return nil, errors.New("address already in use")
	}
	t.Cleanup(func() { uiListen = originalListen })
	withCommandWorkingDirectory(t, root, func() {
		var stdout, stderr bytes.Buffer
		code := run(context.Background(), []string{"ui", "--port", fmt.Sprint(port), "--no-open"}, strings.NewReader(""), &stdout, &stderr)
		if code == 0 || !strings.Contains(stderr.String(), "choose another port with --port") {
			t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
	})
}

func TestUIShutsDownWhenContextIsCancelled(t *testing.T) {
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "skill.mod"), []byte("module example.com/project\nskillmod 1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	configureCommandTestPaths(t, root)
	listener := &blockingListener{closed: make(chan struct{})}
	originalListen := uiListen
	uiListen = func(network, address string) (net.Listener, error) { return listener, nil }
	t.Cleanup(func() { uiListen = originalListen })
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	withCommandWorkingDirectory(t, root, func() {
		var stdout, stderr bytes.Buffer
		code := run(ctx, []string{"ui", "--port", "43124", "--no-open"}, strings.NewReader(""), &stdout, &stderr)
		if code != 0 {
			t.Fatalf("code=%d stdout=%q stderr=%q", code, stdout.String(), stderr.String())
		}
		if !strings.Contains(stdout.String(), "http://127.0.0.1:43124/") {
			t.Fatalf("stdout=%q", stdout.String())
		}
	})
}

type blockingListener struct {
	closed chan struct{}
	once   sync.Once
}

func (listener *blockingListener) Accept() (net.Conn, error) {
	<-listener.closed
	return nil, net.ErrClosed
}

func (listener *blockingListener) Close() error {
	listener.once.Do(func() { close(listener.closed) })
	return nil
}

func (listener *blockingListener) Addr() net.Addr {
	return &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1), Port: 43124}
}
