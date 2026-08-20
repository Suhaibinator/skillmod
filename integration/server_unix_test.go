//go:build !windows

package integration_test

import (
	"bytes"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"
)

func TestSkillmoddServeLifecycleAsProcess(t *testing.T) {
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Skipf("loopback listener unavailable: %v", err)
	}
	address := listener.Addr().String()
	if err := listener.Close(); err != nil {
		t.Fatal(err)
	}

	root := newIntegrationDirectory(t, "registry-serve-")
	database := filepath.Join(root, "registry.db")
	publicURL := "http://" + address + "/modules"
	command := exec.Command(skillmoddBinary,
		"serve",
		"--db", database,
		"--addr", address,
		"--public-url", publicURL,
		"--bootstrap-token", "integration-bootstrap-token",
		"--ingest-workers", "1",
	)
	command.Dir = root
	command.Env = mergedEnvironment(nil)
	var processOutput bytes.Buffer
	command.Stdout = &processOutput
	command.Stderr = &processOutput
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	waited := make(chan error, 1)
	go func() { waited <- command.Wait() }()
	processFinished := false
	t.Cleanup(func() {
		if !processFinished {
			_ = command.Process.Kill()
			select {
			case <-waited:
			case <-time.After(2 * time.Second):
			}
		}
	})

	client := &http.Client{Timeout: 2 * time.Second}
	healthURL := publicURL + "/api/v1/health"
	deadline := time.Now().Add(5 * time.Second)
	var health map[string]string
	for time.Now().Before(deadline) {
		select {
		case waitErr := <-waited:
			processFinished = true
			t.Fatalf("skillmodd exited before becoming healthy: %v\n%s", waitErr, processOutput.String())
		default:
		}
		response, requestErr := client.Get(healthURL)
		if requestErr == nil {
			data, readErr := io.ReadAll(response.Body)
			_ = response.Body.Close()
			if readErr == nil && response.StatusCode == http.StatusOK && json.Unmarshal(data, &health) == nil {
				break
			}
		}
		time.Sleep(25 * time.Millisecond)
	}
	if health["status"] != "ok" {
		_ = command.Process.Kill()
		waitErr := <-waited
		processFinished = true
		t.Fatalf("skillmodd did not become healthy: process=%v output=%s", waitErr, processOutput.String())
	}

	request, err := http.NewRequest(http.MethodPost, publicURL+"/api/v1/namespaces", bytes.NewBufferString(`{"name":"acme"}`))
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Authorization", "Bearer integration-bootstrap-token")
	request.Header.Set("Content-Type", "application/json")
	response, err := client.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	responseBody, readErr := io.ReadAll(response.Body)
	_ = response.Body.Close()
	if readErr != nil {
		t.Fatal(readErr)
	}
	if response.StatusCode != http.StatusCreated {
		t.Fatalf("create namespace returned %d: %s", response.StatusCode, responseBody)
	}

	if err := command.Process.Signal(os.Interrupt); err != nil {
		t.Fatalf("signal skillmodd: %v", err)
	}
	select {
	case waitErr := <-waited:
		processFinished = true
		if waitErr != nil {
			t.Fatalf("skillmodd graceful shutdown: %v\n%s", waitErr, processOutput.String())
		}
	case <-time.After(5 * time.Second):
		_ = command.Process.Kill()
		waitErr := <-waited
		processFinished = true
		t.Fatalf("skillmodd did not stop after interrupt: %v\n%s", waitErr, processOutput.String())
	}

	if _, err := os.Stat(database); err != nil {
		t.Fatalf("registry database missing after shutdown: %v", err)
	}
	if output, err := runProcess(root, nil, skillmoddBinary, "migrate", "--db", database); err != nil {
		t.Fatalf("reopen registry database after shutdown: %v\n%s", err, output)
	}
	if processOutput.Len() == 0 {
		t.Fatal("skillmodd produced no lifecycle log output")
	}
}
