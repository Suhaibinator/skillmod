package registry

import (
	"context"
	"crypto"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"io"
	"math/big"
	"net/http"
	"strings"
	"testing"
	"time"
)

func TestDiscoveryOIDCProviderVerifiesJWTAndUserInfo(t *testing.T) {
	key, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	otherKey, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	const clientID = "skillmod-client"
	const nonce = "test-nonce"
	const issuer = "https://issuer.example.test"
	userSubject := "user-123"
	claims := func() map[string]any {
		now := time.Now()
		return map[string]any{"iss": issuer, "sub": "user-123", "aud": []string{clientID, "secondary"}, "azp": clientID, "exp": now.Add(time.Minute).Unix(), "iat": now.Unix(), "nonce": nonce}
	}
	currentClaims := claims()
	signingKey := key
	client := &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
		switch r.URL.Path {
		case "/.well-known/openid-configuration":
			return jsonHTTPResponse(http.StatusOK, map[string]string{
				"issuer": issuer, "authorization_endpoint": issuer + "/authorize", "token_endpoint": issuer + "/token",
				"userinfo_endpoint": issuer + "/userinfo", "jwks_uri": issuer + "/jwks",
			}), nil
		case "/jwks":
			return jsonHTTPResponse(http.StatusOK, map[string]any{"keys": []any{rsaJWK(&key.PublicKey, "key-1")}}), nil
		case "/token":
			username, password, ok := r.BasicAuth()
			if !ok || username != clientID || password != "secret" {
				return jsonHTTPResponse(http.StatusUnauthorized, map[string]string{"error": "bad client"}), nil
			}
			if err := r.ParseForm(); err != nil || r.Form.Get("code") != "valid-code" || r.Form.Get("code_verifier") != "verifier" {
				return jsonHTTPResponse(http.StatusBadRequest, map[string]string{"error": "bad code"}), nil
			}
			token := signRS256(t, signingKey, "key-1", currentClaims)
			return jsonHTTPResponse(http.StatusOK, map[string]string{"access_token": "access-token", "id_token": token}), nil
		case "/userinfo":
			if r.Header.Get("Authorization") != "Bearer access-token" {
				return jsonHTTPResponse(http.StatusUnauthorized, map[string]string{"error": "bad token"}), nil
			}
			return jsonHTTPResponse(http.StatusOK, map[string]any{"sub": userSubject, "email": "dev@example.com", "email_verified": true, "name": "Developer"}), nil
		default:
			return jsonHTTPResponse(http.StatusNotFound, map[string]string{"error": "not found"}), nil
		}
	})}
	providerInterface, err := newDiscoveryOIDCProvider(OIDCConfig{Issuer: issuer, ClientID: clientID, ClientSecret: "secret", PublicURL: "http://127.0.0.1:8787", HTTPClient: client})
	if err != nil {
		t.Fatal(err)
	}
	provider := providerInterface.(*discoveryOIDCProvider)
	exchange := func() (OIDCIdentity, error) {
		return provider.Exchange(context.Background(), "valid-code", "verifier", nonce, "http://127.0.0.1:8787/api/v1/auth/oidc/callback")
	}
	identity, err := exchange()
	if err != nil {
		t.Fatal(err)
	}
	if identity.Subject != "user-123" || identity.Issuer != issuer || !identity.EmailVerified {
		t.Fatalf("bad identity: %+v", identity)
	}

	userSubject = "different-user"
	if _, err := exchange(); err == nil || !strings.Contains(err.Error(), "sub does not match") {
		t.Fatalf("UserInfo sub mismatch error = %v", err)
	}
	userSubject = "user-123"
	currentClaims = claims()
	currentClaims["exp"] = time.Now().Add(-5 * time.Minute).Unix()
	if _, err := exchange(); err == nil || !strings.Contains(err.Error(), "expired") {
		t.Fatalf("expired token error = %v", err)
	}
	currentClaims = claims()
	currentClaims["aud"] = "other-client"
	currentClaims["azp"] = "other-client"
	if _, err := exchange(); err == nil || !strings.Contains(err.Error(), "audience") {
		t.Fatalf("audience error = %v", err)
	}
	currentClaims = claims()
	signingKey = otherKey
	if _, err := exchange(); err == nil {
		t.Fatal("accepted token with invalid signature")
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func jsonHTTPResponse(status int, value any) *http.Response {
	data, _ := json.Marshal(value)
	return &http.Response{StatusCode: status, Status: http.StatusText(status), Header: make(http.Header), Body: io.NopCloser(strings.NewReader(string(data)))}
}

func rsaJWK(key *rsa.PublicKey, keyID string) map[string]string {
	exponent := big.NewInt(int64(key.E)).Bytes()
	return map[string]string{"kty": "RSA", "kid": keyID, "use": "sig", "alg": "RS256", "n": base64.RawURLEncoding.EncodeToString(key.N.Bytes()), "e": base64.RawURLEncoding.EncodeToString(exponent)}
}

func signRS256(t *testing.T, key *rsa.PrivateKey, keyID string, claims map[string]any) string {
	t.Helper()
	header, err := json.Marshal(map[string]string{"alg": "RS256", "kid": keyID, "typ": "JWT"})
	if err != nil {
		t.Fatal(err)
	}
	payload, err := json.Marshal(claims)
	if err != nil {
		t.Fatal(err)
	}
	encodedHeader := base64.RawURLEncoding.EncodeToString(header)
	encodedPayload := base64.RawURLEncoding.EncodeToString(payload)
	digest := sha256.Sum256([]byte(encodedHeader + "." + encodedPayload))
	signature, err := rsa.SignPKCS1v15(rand.Reader, key, crypto.SHA256, digest[:])
	if err != nil {
		t.Fatal(err)
	}
	return encodedHeader + "." + encodedPayload + "." + base64.RawURLEncoding.EncodeToString(signature)
}
