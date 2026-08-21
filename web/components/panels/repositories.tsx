"use client";

import { FormEvent, useRef, useState } from "react";
import {
  GitFork,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
  UploadCloud,
} from "lucide-react";

import { EmptyState, PanelHeading } from "@/components/panels/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Input, Label } from "@/components/ui/input";
import type { SkillmodController } from "@/hooks/use-skillmod";
import type { Repository, Scope } from "@/lib/models";

interface VersionOption {
  version: string;
  revision?: string;
  time?: string;
}

interface VersionListState {
  repository: string;
  status: "loading" | "ready" | "error";
  versions: VersionOption[];
  message?: string;
}

interface RepositoryDelta {
  path: string;
  kind: "added" | "updated" | "removed";
  before?: Repository;
  after?: Repository;
}

export function RepositoriesPanel({ controller }: { controller: SkillmodController }) {
  const {
    workspace,
    drafts,
    updateDraft,
    discardDraft,
    applyDraft,
    runOperation,
    runOperationAndWait,
    busy,
    editorDirtyScopes,
    isScopeBusy,
  } = controller;
  const [path, setPath] = useState("");
  const [versionQuery, setVersionQuery] = useState("latest");
  const [source, setSource] = useState("");
  const [scope, setScope] = useState<Scope>("repo");
  const [editingPath, setEditingPath] = useState<string | null>(null);
  const [remove, setRemove] = useState<Repository | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState<Scope | null>(null);
  const [resolving, setResolving] = useState(false);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [versionList, setVersionList] = useState<VersionListState | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const pathRef = useRef<HTMLInputElement>(null);
  const versionRef = useRef<HTMLInputElement>(null);
  const sourceRef = useRef<HTMLInputElement>(null);
  if (!workspace) return null;

  const repos = workspace.effective.repos;
  const selectedDraft = drafts[scope];
  const scopeBusy = isScopeBusy(scope);
  const updateScopes = repositoryUpdateScopes(workspace, drafts);
  const updatesBlockedByDirtyText = updateScopes.some(
    (candidateScope) => editorDirtyScopes[candidateScope],
  );
  const deltas = selectedDraft
    ? repositoryDeltas(workspace.layers[scope]?.manifest.repos ?? [], selectedDraft.manifest.repos)
    : [];
  const deltaByPath = new Map(deltas.map((delta) => [delta.path, delta]));

  const focusForm = (field: "path" | "version" = "path") => {
    window.requestAnimationFrame(() => {
      formRef.current?.scrollIntoView?.({ behavior: "smooth", block: "center" });
      const target = field === "version" ? versionRef.current : pathRef.current;
      target?.focus();
      target?.select();
    });
  };

  const clearForm = () => {
    setPath("");
    setVersionQuery("latest");
    setSource("");
    setEditingPath(null);
    setFormError(null);
  };

  const editRepository = (repository: Repository, query = repository.version) => {
    setPath(repository.path);
    setVersionQuery(query);
    setSource(repository.source?.url ?? "");
    setScope(provenanceScope(workspace.provenance, repository.path));
    setEditingPath(repository.path);
    setFormError(null);
    focusForm("version");
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    const cleanPath = path.trim();
    const cleanSource = source.trim();
    const cleanQuery = versionQuery.trim() || "latest";
    if (scopeBusy || resolving) return;
    if (!cleanPath) {
      setFormError("Enter the repository identity used by this workspace.");
      pathRef.current?.focus();
      return;
    }
    if (!cleanSource) {
      setFormError("Enter a Git URL or local repository path.");
      sourceRef.current?.focus();
      return;
    }

    setResolving(true);
    setFormError(null);
    try {
      const resolved = await runOperationAndWait({
        type: "resolve",
        repo: cleanPath,
        query: cleanQuery,
        source: { url: cleanSource },
      });
      if (!resolved) {
        setFormError(
          "Could not resolve that version. Check the Git URL, repository access, and version query, then try again.",
        );
        return;
      }

      const result = resolved.result as { version?: unknown } | undefined;
      if (typeof result?.version !== "string" || !result.version) {
        setFormError(
          "The repository responded, but no immutable version was returned. Try an exact tag or full commit.",
        );
        return;
      }

      const saved = await updateDraft(scope, (manifest) => ({
        ...manifest,
        repos: [
          ...manifest.repos.filter(
            (repository) => repository.path !== (editingPath ?? cleanPath),
          ),
          {
            path: cleanPath,
            version: result.version as string,
            source: { url: cleanSource },
          },
        ],
      }));
      if (saved) {
        clearForm();
        setVersionList(null);
      } else {
        setFormError(
          "The version resolved, but the draft could not be saved. Review the workspace error and try again.",
        );
      }
    } catch {
      setFormError(
        "Could not resolve that version. Check the Git URL, repository access, and version query, then try again.",
      );
    } finally {
      setResolving(false);
    }
  };

  const listVersions = async (repository: Repository) => {
    if (versionList?.repository === repository.path && versionList.status !== "loading") {
      setVersionList(null);
      return;
    }

    setVersionList({ repository: repository.path, status: "loading", versions: [] });
    try {
      const job = await runOperationAndWait({
        type: "version-list",
        repo: repository.path,
        ...(repository.source?.url ? { source: { url: repository.source.url } } : {}),
      });
      if (!job) {
        setVersionList({
          repository: repository.path,
          status: "error",
          versions: [],
          message:
            "Versions could not be loaded. Check repository access, then retry or enter a tag or commit manually.",
        });
        return;
      }
      if (!Array.isArray(job.result)) {
        setVersionList({
          repository: repository.path,
          status: "error",
          versions: [],
          message: "The repository returned an unexpected version list. Enter a tag or commit manually.",
        });
        return;
      }
      setVersionList({
        repository: repository.path,
        status: "ready",
        versions: normalizeVersions(job.result),
      });
    } catch {
      setVersionList({
        repository: repository.path,
        status: "error",
        versions: [],
        message:
          "Versions could not be loaded. Check repository access, then retry or enter a tag or commit manually.",
      });
    }
  };

  const removeRepo = async (repository: Repository) => {
    const repoScope = provenanceScope(workspace.provenance, repository.path);
    setScope(repoScope);
    return updateDraft(repoScope, (manifest) => ({
      ...manifest,
      repos: manifest.repos.filter((item) => item.path !== repository.path),
      maps: manifest.maps.filter((mapping) => mapping.repo !== repository.path),
      replaces: manifest.replaces.filter((replacement) => replacement.repo !== repository.path),
    }));
  };

  const checkAllUpdates = async () => {
    if (checkingUpdates) return;
    if (updateScopes.length === 0 || updatesBlockedByDirtyText) return;
    setCheckingUpdates(true);
    try {
      await Promise.all(
        updateScopes.map((candidateScope) =>
          runOperation({ type: "update-check", scope: candidateScope }),
        ),
      );
    } finally {
      setCheckingUpdates(false);
    }
  };

  return (
    <section aria-labelledby="repositories-title">
      <PanelHeading
        id="repositories-title"
        eyebrow="Sources"
        title="Repositories"
        description="Pin a Git tag or commit, inspect available versions, and stage source changes in the layer that owns them."
        action={
          drafts.repo || drafts.local || drafts.user ? (
            <Badge tone="warn">Unapplied draft</Badge>
          ) : undefined
        }
      />

      <div className="grid gap-4 xl:grid-cols-[1fr_340px]">
        <Card>
          <CardHeader className="flex-row flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="text-sm font-extrabold">Effective sources</h2>
              <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                {repos.length} {repos.length === 1 ? "repository" : "repositories"} in the merged workspace
              </p>
              {updatesBlockedByDirtyText && (
                <p id="repository-update-dirty-help" className="mt-1 text-xs font-semibold text-[var(--warn)]">
                  Save unsaved manifest text before checking these layers.
                </p>
              )}
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void checkAllUpdates()}
              disabled={
                checkingUpdates ||
                busy === "operation:update-check" ||
                updateScopes.length === 0 ||
                updatesBlockedByDirtyText
              }
              aria-describedby={updatesBlockedByDirtyText ? "repository-update-dirty-help" : undefined}
              aria-busy={checkingUpdates}
            >
              <RefreshCw className={`size-3.5 ${checkingUpdates ? "animate-spin" : ""}`} />
              {checkingUpdates ? "Queueing…" : "Check all"}
            </Button>
          </CardHeader>
          <CardContent>
            {repos.length === 0 ? (
              <EmptyState>Add a Git repository to start mapping skills.</EmptyState>
            ) : (
              <div className="divide-y divide-[var(--border)]">
                {repos.map((repository, index) => {
                  const repoScope = provenanceScope(workspace.provenance, repository.path);
                  const delta = deltaByPath.get(repository.path);
                  const versionsOpen = versionList?.repository === repository.path;
                  const versionPanelID = `repository-versions-${index}`;
                  return (
                    <article key={repository.path} className="py-4 first:pt-1">
                      <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-center">
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-[var(--surface-hover)]">
                              <GitFork className="size-4" />
                            </span>
                            <h3 className="truncate font-mono text-sm font-bold">{repository.path}</h3>
                            <Badge tone="info">{repository.version}</Badge>
                            <Badge>{repoScope}</Badge>
                            {delta && (
                              <Badge tone={delta.kind === "removed" ? "danger" : "warn"}>
                                staged {delta.kind}
                              </Badge>
                            )}
                          </div>
                          <p className="ml-10 mt-1 truncate text-xs text-[var(--faint-foreground)]">
                            {repository.source?.url || `https://${repository.path}.git`}
                          </p>
                        </div>
                        <div className="flex flex-wrap items-center gap-1 sm:justify-end">
                          <Button
                            size="sm"
                            variant="ghost"
                            aria-label={`Versions for ${repository.path}`}
                            aria-expanded={versionsOpen}
                            aria-controls={versionPanelID}
                            disabled={versionList?.status === "loading"}
                            onClick={() => void listVersions(repository)}
                          >
                            {versionsOpen && versionList.status === "loading" ? (
                              <RefreshCw className="size-3.5 animate-spin" />
                            ) : (
                              <Search className="size-3.5" />
                            )}
                            {versionsOpen && versionList.status === "loading" ? "Loading…" : "Versions"}
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            aria-label={`Edit ${repository.path}`}
                            onClick={() => editRepository(repository)}
                          >
                            <Pencil className="size-3.5" />
                            Edit
                          </Button>
                          <Button
                            size="icon"
                            variant="ghost"
                            aria-label={`Remove ${repository.path}`}
                            disabled={isScopeBusy(repoScope)}
                            onClick={() => setRemove(repository)}
                          >
                            <Trash2 className="size-4" />
                          </Button>
                        </div>
                      </div>

                      {versionsOpen && (
                        <div
                          id={versionPanelID}
                          aria-live="polite"
                          className="ml-0 mt-3 rounded-xl border border-[var(--border)] bg-[var(--background)] p-3 sm:ml-10"
                        >
                          {versionList.status === "loading" && (
                            <p className="text-xs text-[var(--muted-foreground)]">Loading available versions…</p>
                          )}
                          {versionList.status === "error" && (
                            <p role="alert" className="text-xs font-semibold text-[var(--danger)]">
                              {versionList.message}
                            </p>
                          )}
                          {versionList.status === "ready" && versionList.versions.length === 0 && (
                            <p className="text-xs text-[var(--muted-foreground)]">
                              No semantic-version tags were found. You can still enter a full commit in Version query.
                            </p>
                          )}
                          {versionList.status === "ready" && versionList.versions.length > 0 && (
                            <ul className="max-h-52 space-y-1 overflow-y-auto" aria-label={`Available versions for ${repository.path}`}>
                              {versionList.versions.map((option) => (
                                <li
                                  key={`${option.version}:${option.revision ?? ""}`}
                                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-hover)]"
                                >
                                  <span className="min-w-0">
                                    <span className="flex items-center gap-2 font-mono text-xs font-bold">
                                      {option.version}
                                      {option.version === repository.version && <Badge tone="good">current</Badge>}
                                    </span>
                                    {option.revision && (
                                      <span className="block truncate font-mono text-[10px] text-[var(--faint-foreground)]">
                                        {option.revision.slice(0, 12)}
                                      </span>
                                    )}
                                  </span>
                                  <Button
                                    size="sm"
                                    variant="secondary"
                                    onClick={() => editRepository(repository, option.version)}
                                  >
                                    Use {option.version}
                                  </Button>
                                </li>
                              ))}
                            </ul>
                          )}
                        </div>
                      )}
                    </article>
                  );
                })}
              </div>
            )}

            {selectedDraft && (
              <section
                aria-labelledby="selected-repository-draft-title"
                className="mt-4 rounded-xl border border-[var(--accent-border)] bg-[var(--accent-soft)] p-4"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 id="selected-repository-draft-title" className="text-sm font-extrabold">
                        {scopeLabel(scope)} draft changes
                      </h3>
                      <Badge tone="warn">r{selectedDraft.revision}</Badge>
                    </div>
                    <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                      Review this layer before applying it to disk and syncing skills.
                    </p>
                  </div>
                </div>

                {deltas.length > 0 ? (
                  <ul className="mt-3 space-y-2" aria-label={`${scopeLabel(scope)} staged repository changes`}>
                    {deltas.map((delta) => (
                      <li
                        key={delta.path}
                        className="flex flex-wrap items-center gap-2 rounded-lg border border-[var(--accent-border)] bg-[var(--surface)] px-3 py-2"
                      >
                        <Badge tone={delta.kind === "removed" ? "danger" : "warn"}>{delta.kind}</Badge>
                        <span className="min-w-0 flex-1 truncate font-mono text-xs font-bold">{delta.path}</span>
                        <span className="text-xs text-[var(--muted-foreground)]">
                          {deltaDescription(delta)}
                        </span>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p className="mt-3 text-xs text-[var(--muted-foreground)]">
                    This draft contains mapping, replacement, or disable changes but no repository declaration changes.
                  </p>
                )}

                <div className="mt-4 flex flex-wrap justify-end gap-2">
                  <Button
                    size="sm"
                    variant="secondary"
                    className="h-11 sm:h-8"
                    disabled={scopeBusy}
                    onClick={() => setConfirmDiscard(scope)}
                  >
                    <RotateCcw className="size-3.5" />
                    Discard {scopeLabel(scope).toLowerCase()} draft
                  </Button>
                  <Button
                    size="sm"
                    variant="accent"
                    className="h-11 sm:h-8"
                    disabled={scopeBusy}
                    aria-busy={scopeBusy}
                    onClick={() => void applyDraft(scope, {})}
                  >
                    <UploadCloud className="size-3.5" />
                    Apply {scopeLabel(scope).toLowerCase()} draft & sync
                  </Button>
                </div>
              </section>
            )}
          </CardContent>
        </Card>

        <Card className="h-fit">
          <CardHeader>
            <div className="flex items-center gap-2">
              {editingPath ? (
                <Pencil className="size-4 text-[var(--accent-strong)]" />
              ) : (
                <Plus className="size-4 text-[var(--accent-strong)]" />
              )}
              <h2 className="text-sm font-extrabold">
                {editingPath ? "Edit repository" : "Stage a repository"}
              </h2>
            </div>
            <p className="mt-1 text-xs leading-5 text-[var(--muted-foreground)]">
              Resolve the query to an immutable version. Changes remain in a server-side draft until applied.
            </p>
          </CardHeader>
          <CardContent>
            <form ref={formRef} className="space-y-3" onSubmit={(event) => void save(event)}>
              <div>
                <Label htmlFor="repo-path">Repository path</Label>
                <Input
                  ref={pathRef}
                  id="repo-path"
                  value={path}
                  readOnly={Boolean(editingPath)}
                  onChange={(event) => {
                    setPath(event.target.value);
                    setFormError(null);
                  }}
                  placeholder="github.com/acme/skills"
                  aria-describedby={editingPath ? "repo-path-edit-help" : undefined}
                  required
                />
                {editingPath && (
                  <p id="repo-path-edit-help" className="mt-1.5 text-[11px] text-[var(--faint-foreground)]">
                    Repository identities are stable. Remove and re-add this source to use a different path.
                  </p>
                )}
              </div>
              <div>
                <Label htmlFor="repo-version">Version query</Label>
                <Input
                  ref={versionRef}
                  id="repo-version"
                  value={versionQuery}
                  onChange={(event) => {
                    setVersionQuery(event.target.value);
                    setFormError(null);
                  }}
                  placeholder="latest, v1.2.0, or full commit"
                  aria-describedby="repo-version-help"
                  required
                />
                <p id="repo-version-help" className="mt-1.5 text-[11px] leading-4 text-[var(--faint-foreground)]">
                  Use <strong>latest</strong>, an exact semantic-version tag, or a full Git commit. The saved draft always receives an immutable version.
                </p>
              </div>
              <div>
                <Label htmlFor="repo-source">Git URL or path</Label>
                <Input
                  ref={sourceRef}
                  id="repo-source"
                  value={source}
                  onChange={(event) => {
                    setSource(event.target.value);
                    setFormError(null);
                  }}
                  placeholder="ssh://git@example.com/acme/skills.git"
                  required
                />
              </div>
              <div>
                <Label htmlFor="repo-scope">Configuration layer</Label>
                <select
                  id="repo-scope"
                  value={scope}
                  onChange={(event) => {
                    setScope(event.target.value as Scope);
                    setFormError(null);
                  }}
                  className="h-10 w-full rounded-lg border border-[var(--border)] bg-[var(--background)] px-3 text-sm outline-none focus:ring-2 focus:ring-[var(--ring-soft)]"
                >
                  <option value="repo">Repository · committed</option>
                  <option value="local">Local · workspace only</option>
                  <option value="user">User · defaults</option>
                </select>
              </div>
              <Button
                type="submit"
                variant="accent"
                className="mt-1 w-full"
                disabled={scopeBusy || resolving}
                aria-busy={resolving}
              >
                {resolving ? <RefreshCw className="size-4 animate-spin" /> : <Plus className="size-4" />}
                {resolving
                  ? "Resolving…"
                  : scopeBusy
                    ? "Draft busy…"
                    : editingPath
                      ? "Resolve & stage update"
                      : "Resolve & add to draft"}
              </Button>
              {editingPath && (
                <Button type="button" variant="ghost" className="w-full" onClick={clearForm}>
                  Cancel edit
                </Button>
              )}
              {formError && (
                <p role="alert" className="rounded-lg bg-[var(--danger-soft)] px-3 py-2 text-xs font-semibold text-[var(--danger)]">
                  {formError}
                </p>
              )}
            </form>
          </CardContent>
        </Card>
      </div>

      <ConfirmDialog
        open={remove !== null}
        onOpenChange={(open) => !open && setRemove(null)}
        title="Remove repository from its layer?"
        description={
          remove
            ? `This stages removal of ${remove.path} and its mappings. Nothing changes on disk until the draft is applied.`
            : ""
        }
        confirmLabel="Stage removal"
        danger
        onConfirm={() => (remove ? removeRepo(remove) : false)}
      />

      <ConfirmDialog
        open={confirmDiscard !== null}
        onOpenChange={(open) => !open && setConfirmDiscard(null)}
        title={`Discard the ${confirmDiscard ? scopeLabel(confirmDiscard).toLowerCase() : "selected"} draft?`}
        description="All in-memory repository, mapping, replacement, and disable changes in this layer will be lost. Files on disk are not changed."
        confirmLabel="Discard draft"
        danger
        onConfirm={() => (confirmDiscard ? discardDraft(confirmDiscard) : false)}
      />
    </section>
  );
}

function normalizeVersions(result: unknown[]): VersionOption[] {
  return result.flatMap((item) => {
    if (typeof item === "string" && item.trim()) return [{ version: item.trim() }];
    if (!item || typeof item !== "object") return [];
    const candidate = item as { version?: unknown; revision?: unknown; time?: unknown };
    if (typeof candidate.version !== "string" || !candidate.version.trim()) return [];
    return [{
      version: candidate.version,
      ...(typeof candidate.revision === "string" ? { revision: candidate.revision } : {}),
      ...(typeof candidate.time === "string" ? { time: candidate.time } : {}),
    }];
  });
}

function repositoryDeltas(before: Repository[], after: Repository[]): RepositoryDelta[] {
  const previous = new Map(before.map((repository) => [repository.path, repository]));
  const next = new Map(after.map((repository) => [repository.path, repository]));
  const paths = [...new Set([...previous.keys(), ...next.keys()])].sort();
  const deltas: RepositoryDelta[] = [];
  for (const path of paths) {
    const oldRepository = previous.get(path);
    const newRepository = next.get(path);
    if (!oldRepository && newRepository) {
      deltas.push({ path, kind: "added", after: newRepository });
    } else if (oldRepository && !newRepository) {
      deltas.push({ path, kind: "removed", before: oldRepository });
    } else if (oldRepository && newRepository && !sameRepository(oldRepository, newRepository)) {
      deltas.push({ path, kind: "updated", before: oldRepository, after: newRepository });
    }
  }
  return deltas;
}

function sameRepository(left: Repository, right: Repository) {
  return left.version === right.version && (left.source?.url ?? "") === (right.source?.url ?? "");
}

function deltaDescription(delta: RepositoryDelta) {
  if (delta.kind === "added") return `→ ${delta.after?.version ?? "new"}`;
  if (delta.kind === "removed") return `${delta.before?.version ?? "current"} → removed`;
  return `${delta.before?.version ?? "current"} → ${delta.after?.version ?? "updated"}`;
}

function provenanceScope(
  provenance: Record<string, { scope: Scope }> | undefined,
  path: string,
): Scope {
  return provenance?.[`repo:${path}`]?.scope ?? provenance?.[path]?.scope ?? "repo";
}

function repositoryUpdateScopes(
  workspace: NonNullable<SkillmodController["workspace"]>,
  drafts: SkillmodController["drafts"],
): Scope[] {
  const scopes = new Set<Scope>();
  for (const repository of workspace.effective.repos) {
    scopes.add(provenanceScope(workspace.provenance, repository.path));
  }
  for (const scope of ["repo", "local", "user"] as const) {
    if (drafts[scope]?.manifest.repos.length) scopes.add(scope);
  }
  return [...scopes];
}

function scopeLabel(scope: Scope) {
  if (scope === "repo") return "Repository";
  if (scope === "local") return "Local";
  return "User";
}
