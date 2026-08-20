package registry

import (
	"context"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/subtle"
	"database/sql"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/big"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

// OIDCIdentity is the identity proven by an OIDC provider. Email-based grants
// are honored only when EmailVerified is true.
type OIDCIdentity struct {
	Issuer        string `json:"issuer"`
	Subject       string `json:"subject"`
	Email         string `json:"email,omitempty"`
	EmailVerified bool   `json:"email_verified"`
	DisplayName   string `json:"display_name,omitempty"`
}

// OIDCProvider isolates provider interaction from registry authorization.
// Implementations must authenticate the authorization code and bind it to the
// supplied PKCE verifier, nonce, redirect URI, client, and issuer.
type OIDCProvider interface {
	Issuer() string
	AuthorizationURL(ctx context.Context, state, nonce, codeChallenge, redirectURI string) (string, error)
	Exchange(ctx context.Context, code, verifier, nonce, redirectURI string) (OIDCIdentity, error)
}

type OIDCGrant struct {
	ID        string `json:"id"`
	Namespace string `json:"namespace"`
	Issuer    string `json:"issuer"`
	Subject   string `json:"subject,omitempty"`
	Email     string `json:"email,omitempty"`
	Role      Role   `json:"role"`
}

type oidcSession struct {
	Namespace string
	Verifier  string
	Nonce     string
}

const (
	oidcSessionLifetime         = 10 * time.Minute
	maxOIDCSessionsPerNamespace = 256
	maxOIDCSessionsGlobal       = 4096
)

func (db *DB) CreateOIDCGrant(ctx context.Context, grant OIDCGrant, now time.Time) (OIDCGrant, error) {
	id, err := randomHex(12)
	if err != nil {
		return OIDCGrant{}, err
	}
	grant.ID = id
	grant.Email = strings.ToLower(strings.TrimSpace(grant.Email))
	_, err = db.sql.ExecContext(ctx, `INSERT INTO oidc_grants(id, namespace, issuer, subject, email, role, created_at) VALUES(?,?,?,?,?,?,?)`,
		grant.ID, grant.Namespace, grant.Issuer, grant.Subject, grant.Email, string(grant.Role), formatTime(now.UTC()))
	if isUnique(err) {
		return OIDCGrant{}, ErrConflict
	}
	if err != nil {
		return OIDCGrant{}, fmt.Errorf("create OIDC grant: %w", err)
	}
	return grant, nil
}

func (db *DB) BeginOIDCSession(ctx context.Context, namespace, state, verifier, nonce string, now time.Time) error {
	h := sha256.Sum256([]byte(state))
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return fmt.Errorf("begin OIDC session: %w", err)
	}
	defer tx.Rollback()
	// Used state has no future purpose, and unused state expires at the same
	// ten-minute boundary enforced by ConsumeOIDCSession.
	if _, err := tx.ExecContext(ctx, `DELETE FROM oidc_sessions WHERE used_at IS NOT NULL OR created_at < ?`, formatTime(now.UTC().Add(-oidcSessionLifetime))); err != nil {
		return fmt.Errorf("clean OIDC sessions: %w", err)
	}
	var namespaceCount, globalCount int
	if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM oidc_sessions WHERE namespace=?`, namespace).Scan(&namespaceCount); err != nil {
		return fmt.Errorf("count namespace OIDC sessions: %w", err)
	}
	if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM oidc_sessions`).Scan(&globalCount); err != nil {
		return fmt.Errorf("count OIDC sessions: %w", err)
	}
	if namespaceCount >= maxOIDCSessionsPerNamespace || globalCount >= maxOIDCSessionsGlobal {
		return ErrRateLimit
	}
	_, err = tx.ExecContext(ctx, `INSERT INTO oidc_sessions(state_hash, namespace, verifier, nonce, created_at) VALUES(?,?,?,?,?)`,
		h[:], namespace, verifier, nonce, formatTime(now.UTC()))
	if err != nil {
		return fmt.Errorf("create OIDC session: %w", err)
	}
	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit OIDC session: %w", err)
	}
	return nil
}

// ConsumeOIDCSession marks state as used in the same transaction that reads
// it, preventing concurrent callback replay.
func (db *DB) ConsumeOIDCSession(ctx context.Context, state string, now time.Time) (oidcSession, error) {
	h := sha256.Sum256([]byte(state))
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return oidcSession{}, err
	}
	defer tx.Rollback()
	var s oidcSession
	var created string
	err = tx.QueryRowContext(ctx, `SELECT namespace, verifier, nonce, created_at FROM oidc_sessions WHERE state_hash=? AND used_at IS NULL`, h[:]).
		Scan(&s.Namespace, &s.Verifier, &s.Nonce, &created)
	if errors.Is(err, sql.ErrNoRows) {
		return oidcSession{}, ErrNotFound
	}
	if err != nil {
		return oidcSession{}, fmt.Errorf("read OIDC session: %w", err)
	}
	createdAt, err := parseTime(created)
	if err != nil {
		return oidcSession{}, err
	}
	if now.UTC().Sub(createdAt) > oidcSessionLifetime || now.Before(createdAt.Add(-time.Minute)) {
		return oidcSession{}, ErrForbidden
	}
	res, err := tx.ExecContext(ctx, `UPDATE oidc_sessions SET used_at=? WHERE state_hash=? AND used_at IS NULL`, formatTime(now.UTC()), h[:])
	if err != nil {
		return oidcSession{}, err
	}
	n, _ := res.RowsAffected()
	if n != 1 {
		return oidcSession{}, ErrForbidden
	}
	if err := tx.Commit(); err != nil {
		return oidcSession{}, err
	}
	return s, nil
}

func (db *DB) AuthorizeOIDCIdentity(ctx context.Context, namespace string, identity OIDCIdentity, now time.Time) (Role, error) {
	identity.Email = strings.ToLower(strings.TrimSpace(identity.Email))
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return "", err
	}
	defer tx.Rollback()
	_, err = tx.ExecContext(ctx, `
INSERT INTO oidc_identities(issuer, subject, email, display_name, last_login_at) VALUES(?,?,?,?,?)
ON CONFLICT(issuer, subject) DO UPDATE SET email=excluded.email, display_name=excluded.display_name, last_login_at=excluded.last_login_at`,
		identity.Issuer, identity.Subject, identity.Email, identity.DisplayName, formatTime(now.UTC()))
	if err != nil {
		return "", fmt.Errorf("record OIDC identity: %w", err)
	}
	var role Role
	if identity.EmailVerified && identity.Email != "" {
		err = tx.QueryRowContext(ctx, `
SELECT role FROM oidc_grants
WHERE namespace=? AND issuer=? AND (subject=? OR (subject='' AND email=?))
ORDER BY CASE role WHEN 'owner' THEN 3 WHEN 'publisher' THEN 2 ELSE 1 END DESC LIMIT 1`,
			namespace, identity.Issuer, identity.Subject, identity.Email).Scan(&role)
	} else {
		err = tx.QueryRowContext(ctx, `SELECT role FROM oidc_grants WHERE namespace=? AND issuer=? AND subject=? ORDER BY CASE role WHEN 'owner' THEN 3 WHEN 'publisher' THEN 2 ELSE 1 END DESC LIMIT 1`,
			namespace, identity.Issuer, identity.Subject).Scan(&role)
	}
	if errors.Is(err, sql.ErrNoRows) {
		return "", ErrForbidden
	}
	if err != nil {
		return "", fmt.Errorf("authorize OIDC identity: %w", err)
	}
	if err := tx.Commit(); err != nil {
		return "", err
	}
	return role, nil
}

type discoveryOIDCProvider struct {
	config    OIDCConfig
	mu        sync.Mutex
	discovery oidcDiscovery
	keysMu    sync.Mutex
	keys      []jsonWebKey
}

type oidcDiscovery struct {
	Issuer                string `json:"issuer"`
	AuthorizationEndpoint string `json:"authorization_endpoint"`
	TokenEndpoint         string `json:"token_endpoint"`
	UserinfoEndpoint      string `json:"userinfo_endpoint"`
	JWKSURI               string `json:"jwks_uri"`
}

func newDiscoveryOIDCProvider(config OIDCConfig) (OIDCProvider, error) {
	config.Issuer = strings.TrimSuffix(strings.TrimSpace(config.Issuer), "/")
	config.PublicURL = strings.TrimSuffix(strings.TrimSpace(config.PublicURL), "/")
	if config.Issuer == "" || config.ClientID == "" || config.PublicURL == "" {
		return nil, errors.New("OIDC issuer, client ID, and public URL are required")
	}
	issuerURL, err := url.Parse(config.Issuer)
	if err != nil || issuerURL.Scheme != "https" || issuerURL.Hostname() == "" {
		return nil, errors.New("OIDC issuer must be an HTTPS URL")
	}
	publicURL, err := url.Parse(config.PublicURL)
	if err != nil || publicURL.Hostname() == "" || (publicURL.Scheme != "https" && !(publicURL.Scheme == "http" && isLoopbackHost(publicURL.Hostname()))) {
		return nil, errors.New("OIDC public URL must be HTTPS (HTTP loopback is allowed for development)")
	}
	if config.HTTPClient == nil {
		config.HTTPClient = &http.Client{Timeout: 15 * time.Second}
	} else {
		client := *config.HTTPClient
		config.HTTPClient = &client
	}
	config.HTTPClient.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	return &discoveryOIDCProvider{config: config}, nil
}

func (p *discoveryOIDCProvider) Issuer() string { return p.config.Issuer }

func (p *discoveryOIDCProvider) AuthorizationURL(ctx context.Context, state, nonce, codeChallenge, redirectURI string) (string, error) {
	d, err := p.getDiscovery(ctx)
	if err != nil {
		return "", err
	}
	u, err := url.Parse(d.AuthorizationEndpoint)
	if err != nil {
		return "", err
	}
	q := u.Query()
	q.Set("response_type", "code")
	q.Set("client_id", p.config.ClientID)
	q.Set("redirect_uri", redirectURI)
	q.Set("scope", "openid profile email")
	q.Set("state", state)
	q.Set("nonce", nonce)
	q.Set("code_challenge", codeChallenge)
	q.Set("code_challenge_method", "S256")
	u.RawQuery = q.Encode()
	return u.String(), nil
}

func (p *discoveryOIDCProvider) Exchange(ctx context.Context, code, verifier, nonce, redirectURI string) (OIDCIdentity, error) {
	d, err := p.getDiscovery(ctx)
	if err != nil {
		return OIDCIdentity{}, err
	}
	form := url.Values{
		"grant_type":    {"authorization_code"},
		"code":          {code},
		"redirect_uri":  {redirectURI},
		"client_id":     {p.config.ClientID},
		"code_verifier": {verifier},
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, d.TokenEndpoint, strings.NewReader(form.Encode()))
	if err != nil {
		return OIDCIdentity{}, err
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	if p.config.ClientSecret != "" {
		req.SetBasicAuth(p.config.ClientID, p.config.ClientSecret)
	}
	resp, err := p.config.HTTPClient.Do(req)
	if err != nil {
		return OIDCIdentity{}, fmt.Errorf("OIDC token exchange: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		return OIDCIdentity{}, fmt.Errorf("OIDC token exchange returned %s", resp.Status)
	}
	var tokens struct {
		AccessToken string `json:"access_token"`
		IDToken     string `json:"id_token"`
	}
	if err := decodeLimitedJSON(resp.Body, &tokens, 1<<20); err != nil {
		return OIDCIdentity{}, fmt.Errorf("decode OIDC token response: %w", err)
	}
	if tokens.AccessToken == "" || tokens.IDToken == "" {
		return OIDCIdentity{}, errors.New("OIDC response omitted access_token or id_token")
	}
	claims, err := p.verifyIDToken(ctx, tokens.IDToken, nonce)
	if err != nil {
		return OIDCIdentity{}, fmt.Errorf("verify OIDC ID token: %w", err)
	}
	userinfoReq, err := http.NewRequestWithContext(ctx, http.MethodGet, d.UserinfoEndpoint, nil)
	if err != nil {
		return OIDCIdentity{}, err
	}
	userinfoReq.Header.Set("Authorization", "Bearer "+tokens.AccessToken)
	userinfoResp, err := p.config.HTTPClient.Do(userinfoReq)
	if err != nil {
		return OIDCIdentity{}, fmt.Errorf("OIDC UserInfo: %w", err)
	}
	defer userinfoResp.Body.Close()
	if userinfoResp.StatusCode/100 != 2 {
		return OIDCIdentity{}, fmt.Errorf("OIDC UserInfo returned %s", userinfoResp.Status)
	}
	var identity OIDCIdentity
	var info struct {
		Subject       string `json:"sub"`
		Email         string `json:"email"`
		EmailVerified bool   `json:"email_verified"`
		Name          string `json:"name"`
	}
	if err := decodeLimitedJSON(userinfoResp.Body, &info, 1<<20); err != nil {
		return OIDCIdentity{}, err
	}
	if info.Subject == "" {
		return OIDCIdentity{}, errors.New("OIDC UserInfo omitted sub")
	}
	if subtle.ConstantTimeCompare([]byte(info.Subject), []byte(claims.Subject)) != 1 {
		return OIDCIdentity{}, errors.New("OIDC UserInfo sub does not match ID token sub")
	}
	identity = OIDCIdentity{Issuer: d.Issuer, Subject: info.Subject, Email: info.Email, EmailVerified: info.EmailVerified, DisplayName: info.Name}
	return identity, nil
}

func (p *discoveryOIDCProvider) getDiscovery(ctx context.Context) (oidcDiscovery, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.discovery.AuthorizationEndpoint != "" {
		return p.discovery, nil
	}
	endpoint := p.config.Issuer + "/.well-known/openid-configuration"
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint, nil)
	if err != nil {
		return oidcDiscovery{}, err
	}
	resp, err := p.config.HTTPClient.Do(req)
	if err != nil {
		return oidcDiscovery{}, fmt.Errorf("OIDC discovery: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		return oidcDiscovery{}, fmt.Errorf("OIDC discovery returned %s", resp.Status)
	}
	var d oidcDiscovery
	if err := decodeLimitedJSON(resp.Body, &d, 1<<20); err != nil {
		return oidcDiscovery{}, err
	}
	if d.Issuer != p.config.Issuer || !secureEndpoint(d.AuthorizationEndpoint) || !secureEndpoint(d.TokenEndpoint) || !secureEndpoint(d.UserinfoEndpoint) || !secureEndpoint(d.JWKSURI) {
		return oidcDiscovery{}, errors.New("OIDC discovery metadata is invalid or uses an insecure endpoint")
	}
	p.discovery = d
	return d, nil
}

type oidcTokenClaims struct {
	Issuer          string        `json:"iss"`
	Subject         string        `json:"sub"`
	Audience        audienceClaim `json:"aud"`
	AuthorizedParty string        `json:"azp"`
	ExpiresAt       int64         `json:"exp"`
	IssuedAt        int64         `json:"iat"`
	NotBefore       int64         `json:"nbf,omitempty"`
	Nonce           string        `json:"nonce"`
}

type audienceClaim []string

func (a *audienceClaim) UnmarshalJSON(data []byte) error {
	var one string
	if err := json.Unmarshal(data, &one); err == nil {
		*a = []string{one}
		return nil
	}
	var many []string
	if err := json.Unmarshal(data, &many); err != nil {
		return errors.New("OIDC aud must be a string or string array")
	}
	*a = many
	return nil
}

type jsonWebKey struct {
	KeyType string `json:"kty"`
	KeyID   string `json:"kid"`
	Use     string `json:"use,omitempty"`
	Alg     string `json:"alg,omitempty"`
	N       string `json:"n,omitempty"`
	E       string `json:"e,omitempty"`
	Curve   string `json:"crv,omitempty"`
	X       string `json:"x,omitempty"`
	Y       string `json:"y,omitempty"`
}

func (p *discoveryOIDCProvider) verifyIDToken(ctx context.Context, token, nonce string) (oidcTokenClaims, error) {
	parts := strings.Split(token, ".")
	if len(parts) != 3 {
		return oidcTokenClaims{}, errors.New("ID token is not a compact signed JWT")
	}
	var header struct {
		Algorithm string `json:"alg"`
		KeyID     string `json:"kid"`
		Type      string `json:"typ,omitempty"`
	}
	if err := decodeJWTPart(parts[0], &header); err != nil {
		return oidcTokenClaims{}, fmt.Errorf("decode JWT header: %w", err)
	}
	if header.Algorithm != "RS256" && header.Algorithm != "ES256" {
		return oidcTokenClaims{}, fmt.Errorf("unsupported ID token algorithm %q", header.Algorithm)
	}
	if header.Type != "" && !strings.EqualFold(header.Type, "JWT") {
		return oidcTokenClaims{}, fmt.Errorf("unexpected ID token type %q", header.Type)
	}
	signature, err := base64.RawURLEncoding.DecodeString(parts[2])
	if err != nil {
		return oidcTokenClaims{}, errors.New("invalid JWT signature encoding")
	}
	signingInput := []byte(parts[0] + "." + parts[1])
	verified := false
	var verifyErr error
	for attempt := 0; attempt < 2 && !verified; attempt++ {
		keys, keyErr := p.getSigningKeys(ctx, attempt != 0)
		if keyErr != nil {
			return oidcTokenClaims{}, keyErr
		}
		matched := false
		for _, key := range keys {
			if header.KeyID != "" && key.KeyID != header.KeyID {
				continue
			}
			if key.Use != "" && key.Use != "sig" {
				continue
			}
			if key.Alg != "" && key.Alg != header.Algorithm {
				continue
			}
			matched = true
			if err := verifyJWKSignature(key, header.Algorithm, signingInput, signature); err == nil {
				verified = true
				break
			} else {
				verifyErr = err
			}
		}
		if !matched {
			verifyErr = errors.New("no matching OIDC signing key")
		}
	}
	if !verified {
		if verifyErr == nil {
			verifyErr = errors.New("invalid ID token signature")
		}
		return oidcTokenClaims{}, verifyErr
	}
	var claims oidcTokenClaims
	if err := decodeJWTPart(parts[1], &claims); err != nil {
		return oidcTokenClaims{}, fmt.Errorf("decode JWT claims: %w", err)
	}
	now := time.Now().Unix()
	const skew = int64(60)
	if claims.Issuer != p.config.Issuer {
		return oidcTokenClaims{}, errors.New("ID token issuer mismatch")
	}
	if claims.Subject == "" {
		return oidcTokenClaims{}, errors.New("ID token omitted sub")
	}
	if !claims.Audience.contains(p.config.ClientID) {
		return oidcTokenClaims{}, errors.New("ID token audience does not include client ID")
	}
	if (len(claims.Audience) > 1 && claims.AuthorizedParty == "") || (claims.AuthorizedParty != "" && claims.AuthorizedParty != p.config.ClientID) {
		return oidcTokenClaims{}, errors.New("ID token azp does not identify this client")
	}
	if claims.ExpiresAt == 0 || now > claims.ExpiresAt+skew {
		return oidcTokenClaims{}, errors.New("ID token is expired")
	}
	if claims.IssuedAt == 0 || claims.IssuedAt > now+skew {
		return oidcTokenClaims{}, errors.New("ID token iat is invalid")
	}
	if claims.NotBefore != 0 && now+skew < claims.NotBefore {
		return oidcTokenClaims{}, errors.New("ID token is not yet valid")
	}
	if nonce == "" || subtle.ConstantTimeCompare([]byte(claims.Nonce), []byte(nonce)) != 1 {
		return oidcTokenClaims{}, errors.New("ID token nonce mismatch")
	}
	return claims, nil
}

func (a audienceClaim) contains(want string) bool {
	for _, value := range a {
		if value == want {
			return true
		}
	}
	return false
}

func (p *discoveryOIDCProvider) getSigningKeys(ctx context.Context, refresh bool) ([]jsonWebKey, error) {
	p.keysMu.Lock()
	defer p.keysMu.Unlock()
	if len(p.keys) != 0 && !refresh {
		return append([]jsonWebKey(nil), p.keys...), nil
	}
	discovery, err := p.getDiscovery(ctx)
	if err != nil {
		return nil, err
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, discovery.JWKSURI, nil)
	if err != nil {
		return nil, err
	}
	response, err := p.config.HTTPClient.Do(request)
	if err != nil {
		return nil, fmt.Errorf("fetch OIDC JWKS: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode/100 != 2 {
		return nil, fmt.Errorf("OIDC JWKS returned %s", response.Status)
	}
	var set struct {
		Keys []jsonWebKey `json:"keys"`
	}
	if err := decodeLimitedJSON(response.Body, &set, 2<<20); err != nil {
		return nil, fmt.Errorf("decode OIDC JWKS: %w", err)
	}
	if len(set.Keys) == 0 {
		return nil, errors.New("OIDC JWKS contains no keys")
	}
	if len(set.Keys) > 100 {
		return nil, errors.New("OIDC JWKS contains too many keys")
	}
	p.keys = append([]jsonWebKey(nil), set.Keys...)
	return append([]jsonWebKey(nil), p.keys...), nil
}

func verifyJWKSignature(key jsonWebKey, algorithm string, signingInput, signature []byte) error {
	digest := sha256.Sum256(signingInput)
	switch algorithm {
	case "RS256":
		if key.KeyType != "RSA" {
			return errors.New("OIDC signing key is not RSA")
		}
		nBytes, err := base64.RawURLEncoding.DecodeString(key.N)
		if err != nil {
			return errors.New("invalid RSA modulus")
		}
		if len(nBytes) > 1024 {
			return errors.New("RSA modulus is too large")
		}
		eBytes, err := base64.RawURLEncoding.DecodeString(key.E)
		if err != nil || len(eBytes) == 0 || len(eBytes) > 4 {
			return errors.New("invalid RSA exponent")
		}
		exponent := 0
		for _, value := range eBytes {
			exponent = exponent<<8 | int(value)
		}
		public := &rsa.PublicKey{N: new(big.Int).SetBytes(nBytes), E: exponent}
		if public.N.BitLen() < 2048 || public.E < 3 {
			return errors.New("OIDC RSA signing key is too weak")
		}
		return rsa.VerifyPKCS1v15(public, crypto.SHA256, digest[:], signature)
	case "ES256":
		if key.KeyType != "EC" || key.Curve != "P-256" {
			return errors.New("OIDC signing key is not P-256")
		}
		xBytes, xErr := base64.RawURLEncoding.DecodeString(key.X)
		yBytes, yErr := base64.RawURLEncoding.DecodeString(key.Y)
		if xErr != nil || yErr != nil || len(xBytes) != 32 || len(yBytes) != 32 || len(signature) != 64 {
			return errors.New("invalid ES256 key or signature")
		}
		public := &ecdsa.PublicKey{Curve: elliptic.P256(), X: new(big.Int).SetBytes(xBytes), Y: new(big.Int).SetBytes(yBytes)}
		if !public.Curve.IsOnCurve(public.X, public.Y) {
			return errors.New("invalid ES256 public key")
		}
		if !ecdsa.Verify(public, digest[:], new(big.Int).SetBytes(signature[:32]), new(big.Int).SetBytes(signature[32:])) {
			return errors.New("invalid ES256 signature")
		}
		return nil
	default:
		return errors.New("unsupported JWT signing algorithm")
	}
}

func decodeJWTPart(part string, dst any) error {
	payload, err := base64.RawURLEncoding.DecodeString(part)
	if err != nil {
		return err
	}
	if len(payload) > 1<<20 {
		return errors.New("JWT part too large")
	}
	return json.Unmarshal(payload, dst)
}

func decodeLimitedJSON(r io.Reader, dst any, limit int64) error {
	data, err := io.ReadAll(io.LimitReader(r, limit+1))
	if err != nil {
		return err
	}
	if int64(len(data)) > limit {
		return errors.New("JSON response exceeds size limit")
	}
	return json.Unmarshal(data, dst)
}

func secureEndpoint(raw string) bool {
	u, err := url.Parse(raw)
	return err == nil && u.Scheme == "https" && u.Hostname() != "" && u.User == nil
}

func isLoopbackHost(host string) bool {
	host = strings.ToLower(strings.TrimSuffix(host, "."))
	return host == "localhost" || host == "127.0.0.1" || host == "::1"
}
