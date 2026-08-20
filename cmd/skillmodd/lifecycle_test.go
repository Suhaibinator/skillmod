package main

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/suhaibinator/skillmod/internal/registry"
)

func TestSuperviseServerFailureCancelsWorkerAndRunsShutdown(t *testing.T) {
	serverFailure := errors.New("listener failed")
	shutdownCalled := make(chan struct{})
	workerStopped := make(chan struct{})
	err := supervise(context.Background(),
		func() error { return serverFailure },
		func(context.Context) error {
			close(shutdownCalled)
			return nil
		},
		func(ctx context.Context) error {
			<-ctx.Done()
			close(workerStopped)
			return nil
		},
	)
	if !errors.Is(err, serverFailure) {
		t.Fatalf("supervise error=%v want=%v", err, serverFailure)
	}
	waitClosed(t, shutdownCalled, "shutdown after server failure")
	waitClosed(t, workerStopped, "worker cancellation after server failure")
}

func TestSuperviseWorkerFailureDrainsServer(t *testing.T) {
	workerFailure := errors.New("worker database failed")
	serverStopped := make(chan struct{})
	shutdownCalled := make(chan struct{})
	err := supervise(context.Background(),
		func() error {
			<-serverStopped
			return http.ErrServerClosed
		},
		func(context.Context) error {
			close(shutdownCalled)
			close(serverStopped)
			return nil
		},
		func(context.Context) error { return workerFailure },
	)
	if !errors.Is(err, workerFailure) {
		t.Fatalf("supervise error=%v want wrapped %v", err, workerFailure)
	}
	waitClosed(t, shutdownCalled, "shutdown after worker failure")
}

func TestSuperviseReturnsShutdownFailureAfterJoining(t *testing.T) {
	shutdownFailure := errors.New("drain deadline exceeded")
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	serverStopped := make(chan struct{})
	workerStopped := make(chan struct{})
	err := supervise(ctx,
		func() error {
			<-serverStopped
			return http.ErrServerClosed
		},
		func(context.Context) error {
			close(serverStopped)
			return shutdownFailure
		},
		func(ctx context.Context) error {
			<-ctx.Done()
			close(workerStopped)
			return nil
		},
	)
	if !errors.Is(err, shutdownFailure) {
		t.Fatalf("supervise error=%v want wrapped %v", err, shutdownFailure)
	}
	waitClosed(t, workerStopped, "worker join after shutdown failure")
}

func TestRunServeRejectsInvalidPublicURLWithoutCreatingDatabase(t *testing.T) {
	dbPath := filepath.Join(t.TempDir(), "registry.db")
	err := runServe([]string{"--db", dbPath, "--public-url", "http://registry.example.com"})
	if err == nil {
		t.Fatal("runServe accepted insecure public URL")
	}
	if _, statErr := os.Stat(dbPath); !errors.Is(statErr, os.ErrNotExist) {
		t.Fatalf("invalid configuration created database: %v", statErr)
	}
}

func TestRunMigrateAndBackupPreserveSnapshot(t *testing.T) {
	root := t.TempDir()
	dbPath := filepath.Join(root, "registry.db")
	backupPath := filepath.Join(root, "backup", "registry.db")
	if err := runMigrate([]string{"--db", dbPath}); err != nil {
		t.Fatal(err)
	}
	db, err := registry.OpenDB(dbPath)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.CreateNamespace(context.Background(), "acme", time.Now()); err != nil {
		db.Close()
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	if err := runBackup([]string{"--db", dbPath, "--out", backupPath}); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(backupPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := runBackup([]string{"--db", dbPath, "--out", backupPath}); err == nil {
		t.Fatal("second backup overwrote its destination")
	}
	after, err := os.ReadFile(backupPath)
	if err != nil {
		t.Fatal(err)
	}
	if string(after) != string(before) {
		t.Fatal("failed backup attempt modified the existing snapshot")
	}

	backup, err := registry.OpenDB(backupPath)
	if err != nil {
		t.Fatal(err)
	}
	defer backup.Close()
	namespaces, err := backup.ListNamespaces(context.Background())
	if err != nil || len(namespaces) != 1 || namespaces[0].Name != "acme" {
		t.Fatalf("backup namespaces=%+v err=%v", namespaces, err)
	}
}
