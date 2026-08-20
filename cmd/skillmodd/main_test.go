package main

import (
	"context"
	"errors"
	"net/http"
	"testing"
	"time"
)

func TestSuperviseDrainsServerAndWaitsForWorkerAfterCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	serverStarted := make(chan struct{})
	serverStopped := make(chan struct{})
	shutdownStarted := make(chan struct{})
	handlerReleased := make(chan struct{})
	workerStarted := make(chan struct{})
	workerStopped := make(chan struct{})
	result := make(chan error, 1)

	go func() {
		result <- supervise(ctx,
			func() error {
				close(serverStarted)
				<-serverStopped
				return http.ErrServerClosed
			},
			func(context.Context) error {
				close(shutdownStarted)
				<-handlerReleased
				close(serverStopped)
				return nil
			},
			func(ctx context.Context) error {
				close(workerStarted)
				<-ctx.Done()
				close(workerStopped)
				return nil
			},
		)
	}()

	waitClosed(t, serverStarted, "server start")
	waitClosed(t, workerStarted, "worker start")
	cancel()
	waitClosed(t, shutdownStarted, "server shutdown")
	waitClosed(t, workerStopped, "worker stop")

	select {
	case err := <-result:
		t.Fatalf("supervise returned before the in-flight request drained: %v", err)
	default:
	}
	close(handlerReleased)

	select {
	case err := <-result:
		if err != nil {
			t.Fatalf("supervise: %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("supervise did not return after shutdown completed")
	}
}

func TestSuperviseReportsUnexpectedWorkerExitAfterShutdown(t *testing.T) {
	serverStopped := make(chan struct{})
	err := supervise(context.Background(),
		func() error {
			<-serverStopped
			return http.ErrServerClosed
		},
		func(context.Context) error {
			close(serverStopped)
			return nil
		},
		func(context.Context) error { return nil },
	)
	if !errors.Is(err, errUnexpectedWorkerExit) && err.Error() != "Git ingest worker stopped unexpectedly" {
		t.Fatalf("unexpected error: %v", err)
	}
}

func waitClosed(t *testing.T, ch <-chan struct{}, what string) {
	t.Helper()
	select {
	case <-ch:
	case <-time.After(2 * time.Second):
		t.Fatalf("timed out waiting for %s", what)
	}
}
