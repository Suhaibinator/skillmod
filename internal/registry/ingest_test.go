package registry

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/suhaibinator/skillmod/internal/source"
	"golang.org/x/mod/module"
)

type staticResolver struct {
	addresses []net.IPAddr
	err       error
}

func (r staticResolver) LookupIPAddr(context.Context, string) ([]net.IPAddr, error) {
	return r.addresses, r.err
}

func TestIngestWorkerPublishesAndTransitions(t *testing.T) {
	db, job, artifact := prepareIngestJob(t)
	started := make(chan struct{})
	release := make(chan struct{})
	worker := NewIngestWorker(db, Config{}, IngestWorkerConfig{
		Workers: 1, PollInterval: 5 * time.Millisecond, JobTimeout: 2 * time.Second,
		Resolver: staticResolver{addresses: []net.IPAddr{{IP: net.ParseIP("8.8.8.8")}}},
		Fetch: func(ctx context.Context, got IngestJob, pinned net.IP, _ IngestWorkerConfig) (source.Artifact, error) {
			if got.ID != job.ID || !pinned.Equal(net.ParseIP("8.8.8.8")) {
				return source.Artifact{}, errors.New("unexpected job or pinned IP")
			}
			close(started)
			select {
			case <-release:
				return artifact, nil
			case <-ctx.Done():
				return source.Artifact{}, ctx.Err()
			}
		},
	})
	cancel, workerErr := startTestWorker(t, worker)
	defer cancel()
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("worker did not start job")
	}
	if running := waitForJobStatus(t, db, job.ID, "running"); running.Error != "" {
		t.Fatalf("running job has error %q", running.Error)
	}
	close(release)
	complete := waitForJobStatus(t, db, job.ID, "complete")
	if complete.Error != "" {
		t.Fatalf("complete job has error %q", complete.Error)
	}
	version, err := db.GetVersion(testContext(t), job.ModulePath, job.Version)
	if err != nil {
		t.Fatal(err)
	}
	if version.SourceRevision != artifact.Revision || !strings.Contains(string(version.Mod), "source git") {
		t.Fatalf("bad ingested version: %+v", version)
	}
	var info versionInfo
	if err := json.Unmarshal(version.Info, &info); err != nil {
		t.Fatal(err)
	}
	if info.ContentHash != version.ContentHash || info.Origin.URL != job.SourceURL || info.Origin.Hash != artifact.Revision {
		t.Fatalf("bad Git provenance: %+v", info)
	}
	cancel()
	select {
	case err := <-workerErr:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("worker did not stop")
	}
}

func TestIngestWorkerRejectsPrivateOrMixedDNS(t *testing.T) {
	for _, addresses := range [][]net.IPAddr{
		{{IP: net.ParseIP("127.0.0.1")}},
		{{IP: net.ParseIP("8.8.8.8")}, {IP: net.ParseIP("10.0.0.1")}},
	} {
		t.Run(addresses[len(addresses)-1].IP.String(), func(t *testing.T) {
			db, job, _ := prepareIngestJob(t)
			var fetched atomic.Bool
			worker := NewIngestWorker(db, Config{}, IngestWorkerConfig{
				Workers: 1, PollInterval: 5 * time.Millisecond, JobTimeout: time.Second,
				Resolver: staticResolver{addresses: addresses},
				Fetch: func(context.Context, IngestJob, net.IP, IngestWorkerConfig) (source.Artifact, error) {
					fetched.Store(true)
					return source.Artifact{}, nil
				},
			})
			cancel, workerErr := startTestWorker(t, worker)
			failed := waitForJobStatus(t, db, job.ID, "failed")
			if fetched.Load() {
				t.Fatal("fetch ran for a non-public DNS result")
			}
			if !strings.Contains(failed.Error, "non-public") {
				t.Fatalf("unexpected job error %q", failed.Error)
			}
			cancel()
			select {
			case <-workerErr:
			case <-time.After(time.Second):
				t.Fatal("worker did not stop")
			}
		})
	}
}

func TestIngestWorkerTimeoutFailsJob(t *testing.T) {
	db, job, _ := prepareIngestJob(t)
	worker := NewIngestWorker(db, Config{}, IngestWorkerConfig{
		Workers: 1, PollInterval: 5 * time.Millisecond, JobTimeout: 25 * time.Millisecond,
		Resolver: staticResolver{addresses: []net.IPAddr{{IP: net.ParseIP("8.8.8.8")}}},
		Fetch: func(ctx context.Context, _ IngestJob, _ net.IP, _ IngestWorkerConfig) (source.Artifact, error) {
			<-ctx.Done()
			return source.Artifact{}, ctx.Err()
		},
	})
	cancel, workerErr := startTestWorker(t, worker)
	failed := waitForJobStatus(t, db, job.ID, "failed")
	if !strings.Contains(failed.Error, "deadline") {
		t.Fatalf("unexpected timeout error %q", failed.Error)
	}
	cancel()
	select {
	case <-workerErr:
	case <-time.After(time.Second):
		t.Fatal("worker did not stop")
	}
}

func TestIngestWorkerCancellationRequeuesJobForRestart(t *testing.T) {
	db, job, artifact := prepareIngestJob(t)
	started := make(chan struct{})
	first := NewIngestWorker(db, Config{}, IngestWorkerConfig{
		Workers: 1, PollInterval: 5 * time.Millisecond, JobTimeout: time.Second,
		Resolver: staticResolver{addresses: []net.IPAddr{{IP: net.ParseIP("8.8.8.8")}}},
		Fetch: func(ctx context.Context, _ IngestJob, _ net.IP, _ IngestWorkerConfig) (source.Artifact, error) {
			close(started)
			<-ctx.Done()
			return source.Artifact{}, ctx.Err()
		},
	})
	cancelFirst, firstErr := startTestWorker(t, first)
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("first worker did not start job")
	}
	waitForJobStatus(t, db, job.ID, "running")
	cancelFirst()
	select {
	case err := <-firstErr:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("cancelled worker did not stop")
	}
	requeued := waitForJobStatus(t, db, job.ID, "queued")
	if requeued.Error != "" {
		t.Fatalf("requeued job retained error %q", requeued.Error)
	}
	if _, err := db.GetVersion(testContext(t), job.ModulePath, job.Version); !errors.Is(err, ErrNotFound) {
		t.Fatalf("cancelled job published a version: %v", err)
	}

	second := NewIngestWorker(db, Config{}, IngestWorkerConfig{
		Workers: 1, PollInterval: 5 * time.Millisecond, JobTimeout: time.Second,
		Resolver: staticResolver{addresses: []net.IPAddr{{IP: net.ParseIP("8.8.8.8")}}},
		Fetch: func(context.Context, IngestJob, net.IP, IngestWorkerConfig) (source.Artifact, error) {
			return artifact, nil
		},
	})
	cancelSecond, secondErr := startTestWorker(t, second)
	waitForJobStatus(t, db, job.ID, "complete")
	cancelSecond()
	select {
	case err := <-secondErr:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("restarted worker did not stop")
	}
	if _, err := db.GetVersion(testContext(t), job.ModulePath, job.Version); err != nil {
		t.Fatalf("restarted worker did not publish: %v", err)
	}
}

func TestGitNetworkSecurityArgumentsPinAddress(t *testing.T) {
	args, err := gitNetworkSecurityArgs("https://git.example.com:8443/acme/skills.git", net.ParseIP("8.8.4.4"))
	if err != nil {
		t.Fatal(err)
	}
	joined := strings.Join(args, " ")
	for _, want := range []string{"http.followRedirects=false", "http.curloptResolve=git.example.com:8443:8.8.4.4", "credential.helper=", "protocol.file.allow=never"} {
		if !strings.Contains(joined, want) {
			t.Errorf("security args %q omit %q", joined, want)
		}
	}
}

func TestExpectedIngestPseudoVersionRejectsForgedUnsuffixedV1(t *testing.T) {
	when := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	revision := "abcdef1234567890abcdef1234567890abcdef12"
	expected, err := expectedIngestPseudoVersion("example.com/acme/skills", "", when, revision)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(expected, "v0.0.0-") {
		t.Fatalf("unsuffixed no-base pseudo = %q", expected)
	}
	forged := module.PseudoVersion("v1", "", when, revision[:12])
	if forged == expected {
		t.Fatalf("forged v1 pseudo unexpectedly canonical: %s", forged)
	}
}

func TestHighestCanonicalIngestTagRejectsPseudoTags(t *testing.T) {
	when := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	pseudo := module.PseudoVersion("v9", "", when, "abcdef123456")
	got, err := highestCanonicalIngestTag("example.com/acme/skills", strings.Join([]string{
		"v0.9.0",
		"v1.2.3",
		pseudo,
		"v2.0.0",
		"not-a-version",
	}, "\n"))
	if err != nil {
		t.Fatal(err)
	}
	if got != "v1.2.3" {
		t.Fatalf("highest canonical ancestor = %q; want v1.2.3", got)
	}

	got, err = highestCanonicalIngestTag("example.com/acme/skills/v2", "v1.9.9\nv2.0.0\nv2.1.0\nv3.0.0\n")
	if err != nil {
		t.Fatal(err)
	}
	if got != "v2.1.0" {
		t.Fatalf("highest /v2 ancestor = %q; want v2.1.0", got)
	}
}

func TestExpectedIngestPseudoVersionUsesModulePathMajor(t *testing.T) {
	when := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	revision := "abcdef1234567890abcdef1234567890abcdef12"
	got, err := expectedIngestPseudoVersion("example.com/acme/skills/v3", "", when, revision)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(got, "v3.0.0-") {
		t.Fatalf("/v3 no-base pseudo = %q", got)
	}
}

func prepareIngestJob(t *testing.T) (*DB, IngestJob, source.Artifact) {
	t.Helper()
	db := openTestDB(t)
	ctx := testContext(t)
	if _, err := db.CreateNamespace(ctx, "acme", time.Now()); err != nil {
		t.Fatal(err)
	}
	modulePath := "example.com/acme/git-skills"
	sourceURL := "https://git.example.com/acme/git-skills.git"
	if _, err := db.CreateModule(ctx, Module{Path: modulePath, Namespace: "acme", SourceKind: "git", SourceURL: sourceURL}, time.Now()); err != nil {
		t.Fatal(err)
	}
	job, err := db.CreateIngestJob(ctx, IngestJob{Namespace: "acme", ModulePath: modulePath, Version: "v1.0.0", SourceURL: sourceURL}, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	mod := "module " + modulePath + "\nskillmod 1\nsource git \"" + sourceURL + "\"\nskill review ./skills/review\n"
	archive, err := source.BuildZip(modulePath, "v1.0.0", []source.File{
		{Name: "skill.mod", Data: []byte(mod)},
		{Name: "skills/review/SKILL.md", Data: []byte("---\nname: review\ndescription: Review code\n---\n")},
	})
	if err != nil {
		t.Fatal(err)
	}
	artifact := source.Artifact{ModulePath: modulePath, Version: "v1.0.0", Revision: strings.Repeat("a", 40), Time: time.Now().UTC(), Mod: []byte(mod), Zip: archive, Origin: sourceURL}
	return db, job, artifact
}

func startTestWorker(t *testing.T, worker *IngestWorker) (context.CancelFunc, <-chan error) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	errors := make(chan error, 1)
	go func() { errors <- worker.Run(ctx) }()
	return cancel, errors
}

func waitForJobStatus(t *testing.T, db *DB, id, want string) IngestJob {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		job, err := db.GetIngestJob(testContext(t), id)
		if err != nil {
			t.Fatal(err)
		}
		if job.Status == want {
			return job
		}
		if job.Status == "failed" && want != "failed" {
			t.Fatalf("job failed while waiting for %s: %s", want, job.Error)
		}
		time.Sleep(5 * time.Millisecond)
	}
	t.Fatalf("timed out waiting for job %s", want)
	return IngestJob{}
}

func testContext(t *testing.T) context.Context {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	t.Cleanup(cancel)
	return ctx
}
