package modcache

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"os"
	"os/exec"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

const leaseHelperEnvironment = "SKILLMOD_CACHE_LEASE_HELPER"

func TestLeaseHelperProcess(t *testing.T) {
	if os.Getenv(leaseHelperEnvironment) != "1" {
		return
	}
	lease, err := AcquireLease(os.Getenv("SKILLMOD_CACHE_LEASE_ROOT"), false)
	if err != nil {
		t.Fatal(err)
	}
	defer lease.Close()
	if _, err := fmt.Fprintln(os.Stdout, "locked"); err != nil {
		t.Fatal(err)
	}
	_, _ = io.Copy(io.Discard, os.Stdin)
}

func TestExclusiveLeaseWaitsForSharedLeaseInAnotherProcess(t *testing.T) {
	root := t.TempDir()
	command := exec.Command(os.Args[0], "-test.run=^TestLeaseHelperProcess$")
	command.Env = append(os.Environ(), leaseHelperEnvironment+"=1", "SKILLMOD_CACHE_LEASE_ROOT="+root)
	stdin, err := command.StdinPipe()
	if err != nil {
		t.Fatal(err)
	}
	stdout, err := command.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	var stderr bytes.Buffer
	command.Stderr = &stderr
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	helperDone := make(chan error, 1)
	var helperExited atomic.Bool
	go func() {
		err := command.Wait()
		helperExited.Store(true)
		helperDone <- err
	}()
	t.Cleanup(func() {
		_ = stdin.Close()
		if !helperExited.Load() {
			_ = command.Process.Kill()
		}
	})

	line, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil || strings.TrimSpace(line) != "locked" {
		t.Fatalf("helper readiness = %q, %v; stderr=%s", line, err, stderr.String())
	}

	type result struct {
		lease *Lease
		err   error
	}
	acquired := make(chan result, 1)
	go func() {
		lease, err := AcquireLease(root, true)
		acquired <- result{lease: lease, err: err}
	}()
	select {
	case result := <-acquired:
		if result.lease != nil {
			_ = result.lease.Close()
		}
		t.Fatalf("exclusive lease acquired while helper held shared lease: %v", result.err)
	case <-time.After(150 * time.Millisecond):
	}

	if err := stdin.Close(); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-helperDone:
		if err != nil {
			t.Fatalf("lease helper failed: %v; stderr=%s", err, stderr.String())
		}
	case <-time.After(5 * time.Second):
		t.Fatal("lease helper did not exit")
	}
	select {
	case result := <-acquired:
		if result.err != nil {
			t.Fatal(result.err)
		}
		if err := result.lease.Close(); err != nil {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("exclusive lease did not acquire after shared lease ended")
	}
}
