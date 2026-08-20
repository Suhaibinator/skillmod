// Command skillmodd runs the optional Skillmod SQLite registry and proxy.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"syscall"
	"time"

	"github.com/suhaibinator/skillmod/internal/registry"
)

const usage = `skillmodd - optional Skillmod registry

Usage:
  skillmodd serve   [--db PATH] [--addr HOST:PORT] --public-url URL [--bootstrap-token TOKEN]
  skillmodd migrate [--db PATH]
  skillmodd backup  [--db PATH] --out PATH

Environment:
  SKILLMODD_DB               SQLite database path
  SKILLMODD_ADDR             listen address (default 127.0.0.1:8787)
  SKILLMODD_BOOTSTRAP_TOKEN  initial global owner token
  SKILLMODD_OIDC_ISSUER      OIDC issuer URL
  SKILLMODD_OIDC_CLIENT_ID   OIDC client ID
  SKILLMODD_OIDC_SECRET      OIDC client secret
  SKILLMODD_PUBLIC_URL       externally reachable registry URL
  SKILLMODD_INGEST_WORKERS   maximum concurrent Git ingestion jobs
  SKILLMODD_INGEST_TIMEOUT   deadline for one Git ingestion job
`

var errUnexpectedWorkerExit = errors.New("Git ingest worker stopped unexpectedly")

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "skillmodd:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		fmt.Fprint(os.Stderr, usage)
		return errors.New("a command is required")
	}
	switch args[0] {
	case "serve":
		return runServe(args[1:])
	case "migrate":
		return runMigrate(args[1:])
	case "backup":
		return runBackup(args[1:])
	case "help", "-h", "--help":
		fmt.Print(usage)
		return nil
	default:
		return fmt.Errorf("unknown command %q", args[0])
	}
}

func runServe(args []string) error {
	fs := flag.NewFlagSet("serve", flag.ContinueOnError)
	dbPath := fs.String("db", envOr("SKILLMODD_DB", defaultDBPath()), "SQLite database path")
	addr := fs.String("addr", envOr("SKILLMODD_ADDR", "127.0.0.1:8787"), "HTTP listen address")
	bootstrap := fs.String("bootstrap-token", os.Getenv("SKILLMODD_BOOTSTRAP_TOKEN"), "global owner token")
	oidcIssuer := fs.String("oidc-issuer", os.Getenv("SKILLMODD_OIDC_ISSUER"), "OIDC issuer URL")
	oidcClientID := fs.String("oidc-client-id", os.Getenv("SKILLMODD_OIDC_CLIENT_ID"), "OIDC client ID")
	oidcSecret := fs.String("oidc-client-secret", os.Getenv("SKILLMODD_OIDC_SECRET"), "OIDC client secret")
	publicURL := fs.String("public-url", os.Getenv("SKILLMODD_PUBLIC_URL"), "canonical externally reachable registry URL (required)")
	ingestWorkers := fs.Int("ingest-workers", envInt("SKILLMODD_INGEST_WORKERS", 2), "maximum concurrent Git ingest jobs")
	ingestTimeout := fs.Duration("ingest-timeout", envDuration("SKILLMODD_INGEST_TIMEOUT", 2*time.Minute), "deadline for one Git ingest job")
	ingestRepoLimit := fs.Int64("ingest-repository-limit", envInt64("SKILLMODD_INGEST_REPOSITORY_LIMIT", 250<<20), "maximum temporary Git repository bytes")
	ingestWorkDir := fs.String("ingest-work-dir", os.Getenv("SKILLMODD_INGEST_WORK_DIR"), "temporary Git ingest directory")
	gitBinary := fs.String("git", envOr("SKILLMODD_GIT", "git"), "Git executable for public ingestion")
	maxBody := fs.Int64("max-body", envInt64("SKILLMODD_MAX_BODY", 35<<20), "maximum JSON request bytes")
	maxArtifact := fs.Int64("max-artifact", envInt64("SKILLMODD_MAX_ARTIFACT", 25<<20), "maximum compressed artifact bytes")
	maxExtracted := fs.Int64("max-extracted", envInt64("SKILLMODD_MAX_EXTRACTED", 100<<20), "maximum extracted artifact bytes")
	maxFiles := fs.Int("max-files", envInt("SKILLMODD_MAX_FILES", 10_000), "maximum files per artifact")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %v", fs.Args())
	}
	if *publicURL == "" {
		return errors.New("--public-url is required")
	}
	if err := registry.ValidateRegistryURL(*publicURL); err != nil {
		return err
	}
	db, err := registry.OpenDB(*dbPath)
	if err != nil {
		return err
	}
	defer db.Close()
	config := registry.Config{BootstrapToken: *bootstrap, RegistryURL: *publicURL, MaxBodyBytes: *maxBody, MaxArtifactBytes: *maxArtifact, MaxExtractedSize: *maxExtracted, MaxFiles: *maxFiles}
	if *oidcIssuer != "" || *oidcClientID != "" || *oidcSecret != "" {
		if *oidcIssuer == "" || *oidcClientID == "" {
			return errors.New("--oidc-issuer and --oidc-client-id must be set together")
		}
		config.OIDC = &registry.OIDCConfig{Issuer: *oidcIssuer, ClientID: *oidcClientID, ClientSecret: *oidcSecret, PublicURL: *publicURL}
	}
	h := registry.NewHandler(db, config)
	worker := registry.NewIngestWorker(db, config, registry.IngestWorkerConfig{Workers: *ingestWorkers, JobTimeout: *ingestTimeout, MaxRepositoryBytes: *ingestRepoLimit, WorkDir: *ingestWorkDir, GitBinary: *gitBinary})
	server := &http.Server{
		Addr:              *addr,
		Handler:           h,
		ReadHeaderTimeout: 10 * time.Second,
		ReadTimeout:       30 * time.Second,
		WriteTimeout:      2 * time.Minute,
		IdleTimeout:       2 * time.Minute,
		MaxHeaderBytes:    1 << 20,
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	return supervise(ctx,
		func() error {
			slog.Info("skillmod registry listening", "addr", *addr, "db", *dbPath)
			return server.ListenAndServe()
		},
		server.Shutdown,
		worker.Run,
	)
}

// supervise ensures that every termination path drains the HTTP server and
// waits for the ingest worker. In particular, a signal can make ctx.Done and a
// clean worker result ready at the same time; handling both through this one
// path prevents that race from bypassing Server.Shutdown.
func supervise(
	ctx context.Context,
	runServer func() error,
	shutdownServer func(context.Context) error,
	runWorker func(context.Context) error,
) error {
	runCtx, cancel := context.WithCancel(ctx)
	defer cancel()

	serverErrCh := make(chan error, 1)
	workerErrCh := make(chan error, 1)
	go func() { serverErrCh <- runServer() }()
	go func() { workerErrCh <- runWorker(runCtx) }()

	type firstResult uint8
	const (
		contextDone firstResult = iota
		serverDone
		workerDone
	)

	first := contextDone
	var serverErr, workerErr error
	serverReceived, workerReceived := false, false
	select {
	case <-ctx.Done():
	case serverErr = <-serverErrCh:
		first = serverDone
		serverReceived = true
	case workerErr = <-workerErrCh:
		first = workerDone
		workerReceived = true
	}

	// Stop background work before draining requests, then always shut down the
	// listener—even when the worker happened to win the select above.
	cancel()
	shutdownCtx, shutdownCancel := context.WithTimeout(context.Background(), 15*time.Second)
	shutdownErr := shutdownServer(shutdownCtx)
	shutdownCancel()

	if !serverReceived {
		serverErr = <-serverErrCh
	}
	if !workerReceived {
		workerErr = <-workerErrCh
	}

	if first == serverDone && serverErr != nil && !errors.Is(serverErr, http.ErrServerClosed) {
		return serverErr
	}
	if first == workerDone {
		if workerErr != nil {
			return fmt.Errorf("Git ingest worker: %w", workerErr)
		}
		if ctx.Err() == nil {
			return errUnexpectedWorkerExit
		}
	}
	if shutdownErr != nil {
		return fmt.Errorf("shut down HTTP server: %w", shutdownErr)
	}
	if serverErr != nil && !errors.Is(serverErr, http.ErrServerClosed) {
		return serverErr
	}
	if workerErr != nil {
		return fmt.Errorf("Git ingest worker: %w", workerErr)
	}
	return nil
}

func runMigrate(args []string) error {
	fs := flag.NewFlagSet("migrate", flag.ContinueOnError)
	dbPath := fs.String("db", envOr("SKILLMODD_DB", defaultDBPath()), "SQLite database path")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %v", fs.Args())
	}
	db, err := registry.OpenDB(*dbPath)
	if err != nil {
		return err
	}
	defer db.Close()
	fmt.Printf("migrated %s\n", *dbPath)
	return nil
}

func runBackup(args []string) error {
	fs := flag.NewFlagSet("backup", flag.ContinueOnError)
	dbPath := fs.String("db", envOr("SKILLMODD_DB", defaultDBPath()), "SQLite database path")
	out := fs.String("out", "", "backup destination (required; must not exist)")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %v", fs.Args())
	}
	if *out == "" {
		return errors.New("--out is required")
	}
	db, err := registry.OpenDB(*dbPath)
	if err != nil {
		return err
	}
	defer db.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
	defer cancel()
	if err := db.Backup(ctx, *out); err != nil {
		return err
	}
	fmt.Printf("backed up %s to %s\n", *dbPath, *out)
	return nil
}

func defaultDBPath() string {
	if state, err := os.UserConfigDir(); err == nil {
		return filepath.Join(state, "skillmod", "registry.db")
	}
	return "skillmod-registry.db"
}

func envOr(key, fallback string) string {
	if v := os.Getenv(key); v != "" {
		return v
	}
	return fallback
}
func envInt64(key string, fallback int64) int64 {
	if v, err := strconv.ParseInt(os.Getenv(key), 10, 64); err == nil && v > 0 {
		return v
	}
	return fallback
}
func envInt(key string, fallback int) int {
	if v, err := strconv.Atoi(os.Getenv(key)); err == nil && v > 0 {
		return v
	}
	return fallback
}

func envDuration(key string, fallback time.Duration) time.Duration {
	if v, err := time.ParseDuration(os.Getenv(key)); err == nil && v > 0 {
		return v
	}
	return fallback
}
