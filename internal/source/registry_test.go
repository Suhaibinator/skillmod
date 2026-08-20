package source

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func TestRegistryDefaultClientIsBounded(t *testing.T) {
	registry, err := NewRegistry("http://127.0.0.1:8080", RegistryOptions{})
	if err != nil {
		t.Fatal(err)
	}
	if got := registry.client.Timeout; got != defaultRegistryRequestTimeout {
		t.Fatalf("default client timeout = %s, want %s", got, defaultRegistryRequestTimeout)
	}
	transport, ok := registry.client.Transport.(*http.Transport)
	if !ok {
		t.Fatalf("default client transport = %T, want *http.Transport", registry.client.Transport)
	}
	if got := transport.ResponseHeaderTimeout; got != defaultRegistryResponseHeaderTimeout {
		t.Fatalf("default response-header timeout = %s, want %s", got, defaultRegistryResponseHeaderTimeout)
	}

	t.Run("stalled response headers", func(t *testing.T) {
		assertRegistryStallReturns(t, false)
	})
	t.Run("stalled response body", func(t *testing.T) {
		assertRegistryStallReturns(t, true)
	})
}

func TestRegistryPreservesInjectedClient(t *testing.T) {
	injected := &http.Client{Timeout: 3 * time.Second}
	registry, err := NewRegistry("https://registry.example", RegistryOptions{Client: injected})
	if err != nil {
		t.Fatal(err)
	}
	if registry.client != injected {
		t.Fatal("NewRegistry replaced or copied the explicitly injected HTTP client")
	}
}

func TestRegistryRejectsRedirectBeforeSendingToken(t *testing.T) {
	targetRequests := make(chan string, 1)
	target := newIPv4RegistryTestServer(t, http.HandlerFunc(func(writer http.ResponseWriter, request *http.Request) {
		targetRequests <- request.Header.Get("Authorization")
		writer.WriteHeader(http.StatusNoContent)
	}), false)

	sourceRequests := make(chan string, 1)
	sourceServer := newIPv4RegistryTestServer(t, http.HandlerFunc(func(writer http.ResponseWriter, request *http.Request) {
		sourceRequests <- request.Header.Get("Authorization")
		http.Redirect(writer, request, target.URL+request.URL.Path, http.StatusFound)
	}), true)
	injected := sourceServer.Client()
	registry, err := NewRegistry(sourceServer.URL, RegistryOptions{Client: injected, Token: "secret"})
	if err != nil {
		t.Fatal(err)
	}

	_, err = registry.List(context.Background(), "example.com/acme/skills")
	if !errors.Is(err, errRegistryRedirect) {
		t.Fatalf("redirect error = %v, want %v", err, errRegistryRedirect)
	}
	if got := <-sourceRequests; got != "Bearer secret" {
		t.Fatalf("source authorization = %q, want bearer token", got)
	}
	select {
	case authorization := <-targetRequests:
		t.Fatalf("HTTP redirect target received a request with Authorization %q", authorization)
	default:
	}
	if registry.client != injected {
		t.Fatal("redirect protection mutated or replaced the injected client")
	}
}

func assertRegistryStallReturns(t *testing.T, sendHeaders bool) {
	t.Helper()
	handlerDone := make(chan struct{})
	handler := http.HandlerFunc(func(writer http.ResponseWriter, request *http.Request) {
		if sendHeaders {
			writer.WriteHeader(http.StatusOK)
			writer.(http.Flusher).Flush()
		}
		<-request.Context().Done()
		close(handlerDone)
	})
	server := newIPv4RegistryTestServer(t, handler, false)

	registry, err := NewRegistry(server.URL, RegistryOptions{})
	if err != nil {
		t.Fatal(err)
	}
	transport := registry.client.Transport.(*http.Transport)
	if sendHeaders {
		registry.client.Timeout = 100 * time.Millisecond
	} else {
		transport.ResponseHeaderTimeout = 100 * time.Millisecond
		registry.client.Timeout = 2 * time.Second
	}

	started := time.Now()
	_, err = registry.List(context.Background(), "example.com/acme/skills")
	if err == nil {
		t.Fatal("List unexpectedly succeeded against a stalled registry")
	}
	if elapsed := time.Since(started); elapsed > time.Second {
		t.Fatalf("stalled registry request returned after %s, want less than 1s", elapsed)
	}
	select {
	case <-handlerDone:
	case <-time.After(time.Second):
		t.Fatal("registry request did not cancel and clean up the server handler")
	}
}

func newIPv4RegistryTestServer(t *testing.T, handler http.Handler, useTLS bool) *httptest.Server {
	t.Helper()
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Skipf("loopback listeners are unavailable: %v", err)
	}
	server := &httptest.Server{Listener: listener, Config: &http.Server{Handler: handler}}
	if useTLS {
		server.StartTLS()
	} else {
		server.Start()
	}
	t.Cleanup(server.Close)
	return server
}

func TestRegistryResolveRejectsPatchWithoutCurrentVersion(t *testing.T) {
	t.Parallel()
	requests := 0
	client := &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
		requests++
		return response(http.StatusInternalServerError, nil), nil
	})}
	registry, err := NewRegistry("https://registry.example", RegistryOptions{Client: client})
	if err != nil {
		t.Fatal(err)
	}
	_, err = registry.Resolve(context.Background(), "example.com/acme/skills", "patch")
	if !errors.Is(err, ErrPatchRequiresCurrentVersion) {
		t.Fatalf("Resolve patch error = %v, want ErrPatchRequiresCurrentVersion", err)
	}
	if requests != 0 {
		t.Fatalf("Resolve patch made %d network requests", requests)
	}
}

func TestRegistryFetch(t *testing.T) {
	t.Parallel()
	archive, err := BuildZip("example.com/acme/skills", "v1.2.0", []File{{Name: "skill.mod", Data: []byte("module example.com/acme/skills\n")}})
	if err != nil {
		t.Fatal(err)
	}
	when := time.Date(2025, 2, 3, 4, 5, 6, 0, time.UTC)
	client := &http.Client{Transport: roundTripFunc(func(request *http.Request) (*http.Response, error) {
		if request.Header.Get("Authorization") != "Bearer secret" {
			return response(http.StatusUnauthorized, []byte("unauthorized")), nil
		}
		var body []byte
		switch request.URL.Path {
		case "/example.com/acme/skills/@v/list":
			body = []byte("v1.0.0\nv1.2.0\nv1.3\nv1.4.0+build\n")
		case "/example.com/acme/skills/@latest", "/example.com/acme/skills/@v/v1.2.0.info":
			var buffer strings.Builder
			if err := json.NewEncoder(&buffer).Encode(map[string]any{"Version": "v1.2.0", "Time": when}); err != nil {
				t.Fatal(err)
			}
			body = []byte(buffer.String())
		case "/example.com/acme/skills/@v/v1.2.0.mod":
			body = []byte("module example.com/acme/skills\n")
		case "/example.com/acme/skills/@v/v1.2.0.zip":
			body = archive
		default:
			return response(http.StatusNotFound, nil), nil
		}
		return response(http.StatusOK, body), nil
	})}

	registry, err := NewRegistry("https://registry.example", RegistryOptions{Token: "secret", Client: client})
	if err != nil {
		t.Fatal(err)
	}
	versions, err := registry.List(context.Background(), "example.com/acme/skills")
	if err != nil {
		t.Fatal(err)
	}
	if got, want := versions[0].Version, "v1.2.0"; got != want {
		t.Fatalf("first version = %q, want %q", got, want)
	}
	if got, want := len(versions), 2; got != want {
		t.Fatalf("canonical version count = %d, want %d: %#v", got, want, versions)
	}
	artifact, err := registry.Fetch(context.Background(), "example.com/acme/skills", "v1.2.0")
	if err != nil {
		t.Fatal(err)
	}
	if len(artifact.Zip) != len(archive) || !artifact.Time.Equal(when) {
		t.Fatal("registry fetch returned incomplete artifact")
	}
}

func TestRegistryRejectsNonCanonicalVersions(t *testing.T) {
	t.Parallel()
	t.Run("query before request", func(t *testing.T) {
		requests := 0
		client := &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			requests++
			return response(http.StatusInternalServerError, nil), nil
		})}
		registry, err := NewRegistry("https://registry.example", RegistryOptions{Client: client})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := registry.Resolve(context.Background(), "example.com/acme/skills", "v1.2"); err == nil || !strings.Contains(err.Error(), "not canonical") {
			t.Fatalf("Resolve accepted non-canonical query: %v", err)
		}
		if requests != 0 {
			t.Fatalf("Resolve made %d requests for a non-canonical query", requests)
		}
	})
	t.Run("latest response", func(t *testing.T) {
		client := &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return response(http.StatusOK, []byte(`{"Version":"v1.2"}`)), nil
		})}
		registry, err := NewRegistry("https://registry.example", RegistryOptions{Client: client})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := registry.Resolve(context.Background(), "example.com/acme/skills", "latest"); err == nil || !strings.Contains(err.Error(), "non-canonical") {
			t.Fatalf("Resolve accepted non-canonical registry info: %v", err)
		}
	})
}

func TestRegistryNotFound(t *testing.T) {
	t.Parallel()
	client := &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
		return response(http.StatusNotFound, nil), nil
	})}
	registry, err := NewRegistry("https://registry.example", RegistryOptions{Client: client})
	if err != nil {
		t.Fatal(err)
	}
	_, err = registry.Resolve(context.Background(), "example.com/acme/skills", "v1.0.0")
	if !IsNotFound(err) {
		t.Fatalf("Resolve error = %v, want NotFoundError", err)
	}
}

func TestRegistryRejectsPlaintextRemoteURL(t *testing.T) {
	t.Parallel()
	if _, err := NewRegistry("http://registry.example", RegistryOptions{Token: "secret"}); err == nil {
		t.Fatal("NewRegistry accepted a non-loopback plaintext registry")
	}
	if _, err := NewRegistry("http://127.0.0.1:8080", RegistryOptions{}); err != nil {
		t.Fatalf("NewRegistry rejected loopback development server: %v", err)
	}
}

func TestManagerAppliesTokenToProxyEntries(t *testing.T) {
	t.Parallel()
	manager := Manager{RegistryToken: func(rawURL string) string {
		if rawURL == "https://proxy.example" {
			return "proxy-token"
		}
		return ""
	}}
	proxies, direct, off, err := manager.ParseProxyList("https://proxy.example,direct")
	if err != nil {
		t.Fatal(err)
	}
	if len(proxies) != 1 || !direct || off {
		t.Fatalf("proxy parse = %d, direct=%v, off=%v", len(proxies), direct, off)
	}
	registry, ok := proxies[0].(*Registry)
	if !ok || registry.token != "proxy-token" {
		t.Fatalf("proxy token was not applied: %#v", proxies[0])
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (function roundTripFunc) RoundTrip(request *http.Request) (*http.Response, error) {
	return function(request)
}

func response(status int, body []byte) *http.Response {
	return &http.Response{
		StatusCode: status,
		Status:     http.StatusText(status),
		Header:     make(http.Header),
		Body:       io.NopCloser(strings.NewReader(string(body))),
	}
}
