package registry

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"database/sql"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	_ "modernc.org/sqlite"
)

var (
	ErrNotFound  = errors.New("registry: not found")
	ErrConflict  = errors.New("registry: immutable version already exists")
	ErrForbidden = errors.New("registry: forbidden")
	ErrRateLimit = errors.New("registry: rate limit exceeded")
)

// DB is a single-node registry database. SQLite is deliberately limited to a
// single connection: PRAGMA settings are connection-local and WAL still allows
// concurrent readers from other processes.
type DB struct {
	sql  *sql.DB
	path string
}

// OpenDB opens path, enables WAL and foreign keys, and applies all migrations.
func OpenDB(path string) (*DB, error) {
	if strings.TrimSpace(path) == "" {
		return nil, errors.New("registry: empty database path")
	}
	if path != ":memory:" && !strings.HasPrefix(path, "file:") {
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			return nil, fmt.Errorf("create database directory: %w", err)
		}
	}
	db, err := sql.Open("sqlite", path)
	if err != nil {
		return nil, fmt.Errorf("open sqlite: %w", err)
	}
	db.SetMaxOpenConns(1)
	db.SetMaxIdleConns(1)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	for _, pragma := range []string{
		"PRAGMA foreign_keys = ON",
		"PRAGMA busy_timeout = 5000",
		"PRAGMA journal_mode = WAL",
		"PRAGMA synchronous = NORMAL",
	} {
		if _, err := db.ExecContext(ctx, pragma); err != nil {
			db.Close()
			return nil, fmt.Errorf("configure sqlite (%s): %w", pragma, err)
		}
	}
	r := &DB{sql: db, path: path}
	if err := r.Migrate(ctx); err != nil {
		db.Close()
		return nil, err
	}
	if path != ":memory:" && !strings.HasPrefix(path, "file:") {
		if err := os.Chmod(path, 0o600); err != nil {
			db.Close()
			return nil, fmt.Errorf("protect sqlite database: %w", err)
		}
	}
	return r, nil
}

func (db *DB) Close() error { return db.sql.Close() }

func (db *DB) Ping(ctx context.Context) error { return db.sql.PingContext(ctx) }

// Migrate applies forward-only, idempotent schema migrations.
func (db *DB) Migrate(ctx context.Context) error {
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return fmt.Errorf("begin migration: %w", err)
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, `
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);
`); err != nil {
		return fmt.Errorf("create migration table: %w", err)
	}
	migrations := []string{migrationV1, migrationV2}
	var newest int
	if err := tx.QueryRowContext(ctx, `SELECT COALESCE(MAX(version), 0) FROM schema_migrations`).Scan(&newest); err != nil {
		return fmt.Errorf("read schema version: %w", err)
	}
	if newest > len(migrations) {
		return fmt.Errorf("database schema version %d is newer than this binary supports (%d)", newest, len(migrations))
	}
	for i, migration := range migrations {
		version := i + 1
		var exists int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM schema_migrations WHERE version = ?`, version).Scan(&exists); err != nil {
			return fmt.Errorf("read migration version %d: %w", version, err)
		}
		if exists != 0 {
			continue
		}
		if _, err := tx.ExecContext(ctx, migration); err != nil {
			return fmt.Errorf("apply migration %d: %w", version, err)
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO schema_migrations(version, applied_at) VALUES(?, ?)`,
			version, time.Now().UTC().Format(time.RFC3339Nano)); err != nil {
			return fmt.Errorf("record migration %d: %w", version, err)
		}
	}
	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit migration: %w", err)
	}
	return nil
}

const migrationV1 = `
CREATE TABLE namespaces (
    name TEXT PRIMARY KEY,
    created_at TEXT NOT NULL
);
CREATE TABLE tokens (
    id TEXT PRIMARY KEY,
    token_hash BLOB NOT NULL UNIQUE,
    namespace TEXT REFERENCES namespaces(name) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK(role IN ('reader','publisher','owner')),
    created_at TEXT NOT NULL,
    revoked_at TEXT
);
CREATE TABLE modules (
    path TEXT PRIMARY KEY,
    namespace TEXT NOT NULL REFERENCES namespaces(name) ON DELETE RESTRICT,
    is_private INTEGER NOT NULL DEFAULT 0 CHECK(is_private IN (0,1)),
    description TEXT NOT NULL DEFAULT '',
    source_kind TEXT NOT NULL DEFAULT 'registry',
    source_url TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX modules_namespace_idx ON modules(namespace);
CREATE TABLE artifacts (
    hash TEXT PRIMARY KEY,
    zip_blob BLOB NOT NULL
);
CREATE TABLE versions (
    module_path TEXT NOT NULL REFERENCES modules(path) ON DELETE CASCADE,
    version TEXT NOT NULL,
    published_at TEXT NOT NULL,
    info_blob BLOB NOT NULL,
    mod_blob BLOB NOT NULL,
    content_hash TEXT NOT NULL,
    artifact_hash TEXT NOT NULL REFERENCES artifacts(hash) ON DELETE RESTRICT,
    source_revision TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(module_path, version)
);
CREATE INDEX versions_published_idx ON versions(module_path, published_at DESC);
CREATE TABLE ingest_jobs (
    id TEXT PRIMARY KEY,
    namespace TEXT NOT NULL REFERENCES namespaces(name) ON DELETE CASCADE,
    module_path TEXT NOT NULL,
    version TEXT NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('queued','running','complete','failed')),
    error TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE audit_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    namespace TEXT,
    action TEXT NOT NULL,
    subject TEXT NOT NULL,
    created_at TEXT NOT NULL
);
`

const migrationV2 = `
CREATE TABLE oidc_grants (
    id TEXT PRIMARY KEY,
    namespace TEXT NOT NULL REFERENCES namespaces(name) ON DELETE CASCADE,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    email TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL CHECK(role IN ('reader','publisher','owner')),
    created_at TEXT NOT NULL,
    CHECK(subject <> '' OR email <> '')
);
CREATE UNIQUE INDEX oidc_grants_subject_idx ON oidc_grants(namespace, issuer, subject) WHERE subject <> '';
CREATE UNIQUE INDEX oidc_grants_email_idx ON oidc_grants(namespace, issuer, email) WHERE email <> '';
CREATE TABLE oidc_sessions (
    state_hash BLOB PRIMARY KEY,
    namespace TEXT NOT NULL REFERENCES namespaces(name) ON DELETE CASCADE,
    verifier TEXT NOT NULL,
    nonce TEXT NOT NULL,
    created_at TEXT NOT NULL,
    used_at TEXT
);
CREATE TABLE oidc_identities (
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    email TEXT NOT NULL DEFAULT '',
    display_name TEXT NOT NULL DEFAULT '',
    last_login_at TEXT NOT NULL,
    PRIMARY KEY(issuer, subject)
);
`

type Namespace struct {
	Name      string    `json:"name"`
	CreatedAt time.Time `json:"created_at"`
}

type Module struct {
	Path        string    `json:"path"`
	Namespace   string    `json:"namespace"`
	Private     bool      `json:"private"`
	Description string    `json:"description,omitempty"`
	SourceKind  string    `json:"source_kind"`
	SourceURL   string    `json:"source_url,omitempty"`
	CreatedAt   time.Time `json:"created_at"`
	UpdatedAt   time.Time `json:"updated_at"`
}

type Version struct {
	ModulePath     string    `json:"module"`
	Version        string    `json:"version"`
	PublishedAt    time.Time `json:"published_at"`
	Info           []byte    `json:"-"`
	Mod            []byte    `json:"-"`
	Zip            []byte    `json:"-"`
	ContentHash    string    `json:"content_hash"`
	ArtifactHash   string    `json:"-"`
	SourceRevision string    `json:"source_revision,omitempty"`
}

type SearchResult struct {
	Path        string `json:"path"`
	Namespace   string `json:"namespace"`
	Description string `json:"description,omitempty"`
	Latest      string `json:"latest,omitempty"`
}

type IngestJob struct {
	ID         string    `json:"id"`
	Namespace  string    `json:"namespace"`
	ModulePath string    `json:"module"`
	Version    string    `json:"version"`
	SourceURL  string    `json:"source_url"`
	Status     string    `json:"status"`
	Error      string    `json:"error,omitempty"`
	CreatedAt  time.Time `json:"created_at"`
	UpdatedAt  time.Time `json:"updated_at"`
}

func (db *DB) CreateNamespace(ctx context.Context, name string, now time.Time) (Namespace, error) {
	created := now.UTC()
	_, err := db.sql.ExecContext(ctx, `INSERT INTO namespaces(name, created_at) VALUES(?, ?)`, name, formatTime(created))
	if isUnique(err) {
		return Namespace{}, ErrConflict
	}
	if err != nil {
		return Namespace{}, fmt.Errorf("create namespace: %w", err)
	}
	return Namespace{Name: name, CreatedAt: created}, nil
}

func (db *DB) ListNamespaces(ctx context.Context) ([]Namespace, error) {
	rows, err := db.sql.QueryContext(ctx, `SELECT name, created_at FROM namespaces ORDER BY name`)
	if err != nil {
		return nil, fmt.Errorf("list namespaces: %w", err)
	}
	defer rows.Close()
	var out []Namespace
	for rows.Next() {
		var n Namespace
		var ts string
		if err := rows.Scan(&n.Name, &ts); err != nil {
			return nil, err
		}
		n.CreatedAt, err = parseTime(ts)
		if err != nil {
			return nil, err
		}
		out = append(out, n)
	}
	return out, rows.Err()
}

func (db *DB) CreateModule(ctx context.Context, m Module, now time.Time) (Module, error) {
	created := now.UTC()
	if m.SourceKind == "" {
		m.SourceKind = "registry"
	}
	_, err := db.sql.ExecContext(ctx, `INSERT INTO modules(path, namespace, is_private, description, source_kind, source_url, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?)`,
		m.Path, m.Namespace, m.Private, m.Description, m.SourceKind, m.SourceURL, formatTime(created), formatTime(created))
	if isUnique(err) {
		return Module{}, ErrConflict
	}
	if err != nil {
		return Module{}, fmt.Errorf("create module: %w", err)
	}
	m.CreatedAt, m.UpdatedAt = created, created
	return m, nil
}

func (db *DB) GetModule(ctx context.Context, path string) (Module, error) {
	var m Module
	var private int
	var created, updated string
	err := db.sql.QueryRowContext(ctx, `SELECT path, namespace, is_private, description, source_kind, source_url, created_at, updated_at FROM modules WHERE path=?`, path).
		Scan(&m.Path, &m.Namespace, &private, &m.Description, &m.SourceKind, &m.SourceURL, &created, &updated)
	if errors.Is(err, sql.ErrNoRows) {
		return Module{}, ErrNotFound
	}
	if err != nil {
		return Module{}, fmt.Errorf("get module: %w", err)
	}
	m.Private = private != 0
	m.CreatedAt, err = parseTime(created)
	if err != nil {
		return Module{}, err
	}
	m.UpdatedAt, err = parseTime(updated)
	if err != nil {
		return Module{}, err
	}
	return m, nil
}

// PublishVersion atomically inserts an immutable artifact and its audit event.
func (db *DB) PublishVersion(ctx context.Context, v Version, now time.Time) error {
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return fmt.Errorf("begin publish: %w", err)
	}
	defer tx.Rollback()
	var namespace string
	if err := tx.QueryRowContext(ctx, `SELECT namespace FROM modules WHERE path=?`, v.ModulePath).Scan(&namespace); errors.Is(err, sql.ErrNoRows) {
		return ErrNotFound
	} else if err != nil {
		return fmt.Errorf("look up module: %w", err)
	}
	artifactDigest := sha256.Sum256(v.Zip)
	v.ArtifactHash = "sha256:" + hex.EncodeToString(artifactDigest[:])
	if _, err := tx.ExecContext(ctx, `INSERT INTO artifacts(hash, zip_blob) VALUES(?, ?) ON CONFLICT(hash) DO NOTHING`, v.ArtifactHash, v.Zip); err != nil {
		return fmt.Errorf("store artifact: %w", err)
	}
	_, err = tx.ExecContext(ctx, `INSERT INTO versions(module_path, version, published_at, info_blob, mod_blob, content_hash, artifact_hash, source_revision) VALUES(?,?,?,?,?,?,?,?)`,
		v.ModulePath, v.Version, formatTime(now.UTC()), v.Info, v.Mod, v.ContentHash, v.ArtifactHash, v.SourceRevision)
	if isUnique(err) {
		return ErrConflict
	}
	if err != nil {
		return fmt.Errorf("insert version: %w", err)
	}
	if _, err := tx.ExecContext(ctx, `UPDATE modules SET updated_at=? WHERE path=?`, formatTime(now.UTC()), v.ModulePath); err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, `INSERT INTO audit_events(namespace, action, subject, created_at) VALUES(?,?,?,?)`, namespace, "publish", v.ModulePath+"@"+v.Version, formatTime(now.UTC())); err != nil {
		return err
	}
	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit publish: %w", err)
	}
	return nil
}

func (db *DB) GetVersion(ctx context.Context, modulePath, version string) (Version, error) {
	var v Version
	var published string
	err := db.sql.QueryRowContext(ctx, `
SELECT v.module_path, v.version, v.published_at, v.info_blob, v.mod_blob, a.zip_blob,
       v.content_hash, v.artifact_hash, v.source_revision
FROM versions v JOIN artifacts a ON a.hash=v.artifact_hash
WHERE v.module_path=? AND v.version=?`, modulePath, version).
		Scan(&v.ModulePath, &v.Version, &published, &v.Info, &v.Mod, &v.Zip, &v.ContentHash, &v.ArtifactHash, &v.SourceRevision)
	if errors.Is(err, sql.ErrNoRows) {
		return Version{}, ErrNotFound
	}
	if err != nil {
		return Version{}, fmt.Errorf("get version: %w", err)
	}
	v.PublishedAt, err = parseTime(published)
	if err != nil {
		return Version{}, err
	}
	return v, nil
}

func (db *DB) ListVersions(ctx context.Context, modulePath string) ([]Version, error) {
	rows, err := db.sql.QueryContext(ctx, `SELECT version, published_at, content_hash, source_revision FROM versions WHERE module_path=?`, modulePath)
	if err != nil {
		return nil, fmt.Errorf("list versions: %w", err)
	}
	defer rows.Close()
	var out []Version
	for rows.Next() {
		var v Version
		var published string
		v.ModulePath = modulePath
		if err := rows.Scan(&v.Version, &published, &v.ContentHash, &v.SourceRevision); err != nil {
			return nil, err
		}
		v.PublishedAt, err = parseTime(published)
		if err != nil {
			return nil, err
		}
		out = append(out, v)
	}
	return out, rows.Err()
}

func (db *DB) Search(ctx context.Context, query string, includePrivate func(Module) bool) ([]SearchResult, error) {
	like := "%" + escapeLike(query) + "%"
	rows, err := db.sql.QueryContext(ctx, `
SELECT m.path, m.namespace, m.is_private, m.description, m.source_kind, m.source_url
FROM modules m
WHERE m.path LIKE ? ESCAPE '\' OR m.description LIKE ? ESCAPE '\'
ORDER BY m.path LIMIT 100`, like, like)
	if err != nil {
		return nil, fmt.Errorf("search modules: %w", err)
	}
	var modules []Module
	for rows.Next() {
		var m Module
		var private int
		if err := rows.Scan(&m.Path, &m.Namespace, &private, &m.Description, &m.SourceKind, &m.SourceURL); err != nil {
			rows.Close()
			return nil, err
		}
		m.Private = private != 0
		if m.Private && (includePrivate == nil || !includePrivate(m)) {
			continue
		}
		modules = append(modules, m)
	}
	if err := rows.Err(); err != nil {
		rows.Close()
		return nil, err
	}
	if err := rows.Close(); err != nil {
		return nil, err
	}
	// Close the module cursor before querying versions: registry databases use
	// one SQLite connection so nested queries while rows are open would block.
	out := make([]SearchResult, 0, len(modules))
	for _, m := range modules {
		versions, err := db.ListVersions(ctx, m.Path)
		if err != nil {
			return nil, err
		}
		out = append(out, SearchResult{
			Path: m.Path, Namespace: m.Namespace, Description: m.Description,
			Latest: latestVersion(versions),
		})
	}
	return out, nil
}

type Role string

const (
	RoleReader    Role = "reader"
	RolePublisher Role = "publisher"
	RoleOwner     Role = "owner"
)

type Token struct {
	ID        string `json:"id"`
	Namespace string `json:"namespace,omitempty"`
	Role      Role   `json:"role"`
}

func (db *DB) CreateToken(ctx context.Context, namespace string, role Role, now time.Time) (Token, string, error) {
	id, err := randomHex(12)
	if err != nil {
		return Token{}, "", err
	}
	secret, err := randomHex(32)
	if err != nil {
		return Token{}, "", err
	}
	raw := "skm_" + secret
	h := sha256.Sum256([]byte(raw))
	var namespaceArg any
	if namespace != "" {
		namespaceArg = namespace
	}
	_, err = db.sql.ExecContext(ctx, `INSERT INTO tokens(id, token_hash, namespace, role, created_at) VALUES(?,?,?,?,?)`, id, h[:], namespaceArg, string(role), formatTime(now.UTC()))
	if err != nil {
		return Token{}, "", fmt.Errorf("create token: %w", err)
	}
	return Token{ID: id, Namespace: namespace, Role: role}, raw, nil
}

func (db *DB) Authenticate(ctx context.Context, raw string) (Token, error) {
	if raw == "" {
		return Token{}, ErrForbidden
	}
	h := sha256.Sum256([]byte(raw))
	var t Token
	var stored []byte
	var ns sql.NullString
	err := db.sql.QueryRowContext(ctx, `SELECT id, token_hash, namespace, role FROM tokens WHERE token_hash=? AND revoked_at IS NULL`, h[:]).
		Scan(&t.ID, &stored, &ns, &t.Role)
	if errors.Is(err, sql.ErrNoRows) {
		return Token{}, ErrForbidden
	}
	if err != nil {
		return Token{}, fmt.Errorf("authenticate token: %w", err)
	}
	if subtle.ConstantTimeCompare(stored, h[:]) != 1 {
		return Token{}, ErrForbidden
	}
	t.Namespace = ns.String
	return t, nil
}

func (db *DB) GetActiveToken(ctx context.Context, id string) (Token, error) {
	var t Token
	var namespace sql.NullString
	err := db.sql.QueryRowContext(ctx, `SELECT id, namespace, role FROM tokens WHERE id=? AND revoked_at IS NULL`, id).
		Scan(&t.ID, &namespace, &t.Role)
	if errors.Is(err, sql.ErrNoRows) {
		return Token{}, ErrNotFound
	}
	if err != nil {
		return Token{}, fmt.Errorf("get token: %w", err)
	}
	t.Namespace = namespace.String
	return t, nil
}

func (db *DB) RevokeToken(ctx context.Context, id string, now time.Time) error {
	res, err := db.sql.ExecContext(ctx, `UPDATE tokens SET revoked_at=? WHERE id=? AND revoked_at IS NULL`, formatTime(now.UTC()), id)
	if err != nil {
		return err
	}
	n, _ := res.RowsAffected()
	if n == 0 {
		return ErrNotFound
	}
	return nil
}

func (db *DB) CreateIngestJob(ctx context.Context, j IngestJob, now time.Time) (IngestJob, error) {
	id, err := randomHex(16)
	if err != nil {
		return IngestJob{}, err
	}
	j.ID, j.Status, j.CreatedAt, j.UpdatedAt = id, "queued", now.UTC(), now.UTC()
	_, err = db.sql.ExecContext(ctx, `INSERT INTO ingest_jobs(id, namespace, module_path, version, source_url, status, error, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)`, j.ID, j.Namespace, j.ModulePath, j.Version, j.SourceURL, j.Status, "", formatTime(j.CreatedAt), formatTime(j.UpdatedAt))
	if err != nil {
		return IngestJob{}, fmt.Errorf("create ingest job: %w", err)
	}
	return j, nil
}

func (db *DB) GetIngestJob(ctx context.Context, id string) (IngestJob, error) {
	var j IngestJob
	var created, updated string
	err := db.sql.QueryRowContext(ctx, `SELECT id, namespace, module_path, version, source_url, status, error, created_at, updated_at FROM ingest_jobs WHERE id=?`, id).
		Scan(&j.ID, &j.Namespace, &j.ModulePath, &j.Version, &j.SourceURL, &j.Status, &j.Error, &created, &updated)
	if errors.Is(err, sql.ErrNoRows) {
		return IngestJob{}, ErrNotFound
	}
	if err != nil {
		return IngestJob{}, err
	}
	j.CreatedAt, err = parseTime(created)
	if err != nil {
		return IngestJob{}, err
	}
	j.UpdatedAt, err = parseTime(updated)
	if err != nil {
		return IngestJob{}, err
	}
	return j, nil
}

func (db *DB) ResetRunningIngestJobs(ctx context.Context, now time.Time) error {
	_, err := db.sql.ExecContext(ctx, `UPDATE ingest_jobs SET status='queued', error='', updated_at=? WHERE status='running'`, formatTime(now.UTC()))
	if err != nil {
		return fmt.Errorf("reset interrupted ingest jobs: %w", err)
	}
	return nil
}

func (db *DB) ClaimIngestJob(ctx context.Context, now time.Time) (IngestJob, error) {
	tx, err := db.sql.BeginTx(ctx, nil)
	if err != nil {
		return IngestJob{}, err
	}
	defer tx.Rollback()
	var j IngestJob
	var created, updated string
	err = tx.QueryRowContext(ctx, `
SELECT id, namespace, module_path, version, source_url, status, error, created_at, updated_at
FROM ingest_jobs WHERE status='queued' ORDER BY created_at, id LIMIT 1`).
		Scan(&j.ID, &j.Namespace, &j.ModulePath, &j.Version, &j.SourceURL, &j.Status, &j.Error, &created, &updated)
	if errors.Is(err, sql.ErrNoRows) {
		return IngestJob{}, ErrNotFound
	}
	if err != nil {
		return IngestJob{}, fmt.Errorf("select ingest job: %w", err)
	}
	res, err := tx.ExecContext(ctx, `UPDATE ingest_jobs SET status='running', error='', updated_at=? WHERE id=? AND status='queued'`, formatTime(now.UTC()), j.ID)
	if err != nil {
		return IngestJob{}, fmt.Errorf("claim ingest job: %w", err)
	}
	count, _ := res.RowsAffected()
	if count != 1 {
		return IngestJob{}, ErrNotFound
	}
	if err := tx.Commit(); err != nil {
		return IngestJob{}, err
	}
	j.Status, j.Error, j.UpdatedAt = "running", "", now.UTC()
	j.CreatedAt, err = parseTime(created)
	if err != nil {
		return IngestJob{}, err
	}
	return j, nil
}

func (db *DB) FinishIngestJob(ctx context.Context, id, status, message string, now time.Time) error {
	if status != "complete" && status != "failed" && status != "queued" {
		return fmt.Errorf("invalid ingest terminal status %q", status)
	}
	if len(message) > 4096 {
		message = message[:4096]
	}
	res, err := db.sql.ExecContext(ctx, `UPDATE ingest_jobs SET status=?, error=?, updated_at=? WHERE id=? AND status='running'`, status, message, formatTime(now.UTC()), id)
	if err != nil {
		return fmt.Errorf("finish ingest job: %w", err)
	}
	count, _ := res.RowsAffected()
	if count != 1 {
		return ErrNotFound
	}
	return nil
}

// Backup creates a consistent SQLite snapshot. SQLite refuses to overwrite an
// existing file, which protects operators from accidental destructive backups.
func (db *DB) Backup(ctx context.Context, destination string) error {
	if strings.TrimSpace(destination) == "" {
		return errors.New("registry: empty backup path")
	}
	abs, err := filepath.Abs(destination)
	if err != nil {
		return err
	}
	if db.path != ":memory:" {
		source, _ := filepath.Abs(strings.TrimPrefix(db.path, "file:"))
		if source == abs {
			return errors.New("registry: backup destination is the live database")
		}
	}
	if err := os.MkdirAll(filepath.Dir(abs), 0o700); err != nil {
		return err
	}
	if _, err := os.Stat(abs); err == nil {
		return fmt.Errorf("registry: backup destination already exists: %s", abs)
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	_, err = db.sql.ExecContext(ctx, `VACUUM INTO ?`, abs)
	if err != nil {
		return fmt.Errorf("backup database: %w", err)
	}
	if err := os.Chmod(abs, 0o600); err != nil {
		return fmt.Errorf("protect backup database: %w", err)
	}
	return nil
}

func randomHex(n int) (string, error) {
	b := make([]byte, n)
	if _, err := rand.Read(b); err != nil {
		return "", err
	}
	return hex.EncodeToString(b), nil
}

func formatTime(t time.Time) string         { return t.UTC().Format(time.RFC3339Nano) }
func parseTime(v string) (time.Time, error) { return time.Parse(time.RFC3339Nano, v) }
func isUnique(err error) bool {
	return err != nil && strings.Contains(strings.ToLower(err.Error()), "unique constraint")
}
func escapeLike(v string) string {
	v = strings.ReplaceAll(v, `\`, `\\`)
	v = strings.ReplaceAll(v, `%`, `\%`)
	return strings.ReplaceAll(v, `_`, `\_`)
}
