"use client";

import { FormEvent, useRef, useState } from "react";
import { Ban, FolderSearch2, Link2, Plus, RefreshCw, Sparkles, Trash2 } from "lucide-react";

import { EmptyState, PanelHeading } from "@/components/panels/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Input, Label } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import type { SkillmodController } from "@/hooks/use-skillmod";
import type { Draft, Scope, SkillMap, Workspace } from "@/lib/models";

interface SkillRow {
  mapping: SkillMap;
  mapScope: Scope;
  enabled: boolean;
  disableScope?: Scope;
}

interface DiscoveryResult {
  dir: string;
  name?: string;
  description?: string;
  error?: string;
}

interface DiscoveryTuple {
  repository: string;
  version: string;
  source: string;
}

interface DiscoveryState {
  tuple: DiscoveryTuple;
  results: DiscoveryResult[];
}

interface MappingErrors {
  repo?: string;
  dir?: string;
  alias?: string;
  submit?: string;
}

interface SkillDraftChange {
  key: string;
  scope: Scope;
  alias: string;
  kind: "mapping added" | "mapping updated" | "mapping removed" | "enabled" | "disabled";
  detail?: string;
}

export function SkillsPanel({ controller }: { controller: SkillmodController }) {
  const { workspace, drafts, updateDraft, runOperationAndWait, isScopeBusy } = controller;
  const [repo, setRepo] = useState("");
  const [dir, setDir] = useState("skills/");
  const [alias, setAlias] = useState("");
  const [scope, setScope] = useState<Scope>("repo");
  const [mappingErrors, setMappingErrors] = useState<MappingErrors>({});
  const [discoverRepo, setDiscoverRepo] = useState("");
  const [discoverVersion, setDiscoverVersion] = useState("");
  const [discoverSource, setDiscoverSource] = useState("");
  const [discovering, setDiscovering] = useState(false);
  const [discovery, setDiscovery] = useState<DiscoveryState | null>(null);
  const [discoverError, setDiscoverError] = useState<string | null>(null);
  const discoveryRequest = useRef(0);
  const mappingFormRef = useRef<HTMLFormElement>(null);
  const mappingRepoRef = useRef<HTMLSelectElement>(null);
  const directoryRef = useRef<HTMLInputElement>(null);
  const aliasRef = useRef<HTMLInputElement>(null);
  if (!workspace) return null;

  const rows = visibleSkillRows(workspace);
  const stagedChanges = skillDraftChanges(workspace, drafts);
  const discovered = workspace.skills ?? [];
  const currentTuple = discoveryTuple(discoverRepo, discoverVersion, discoverSource);
  const activeDiscovery = discovery && sameDiscoveryTuple(discovery.tuple, currentTuple)
    ? discovery
    : null;
  const scopeBusy = isScopeBusy(scope);

  const clearMappingError = (field: keyof MappingErrors) => {
    setMappingErrors((current) => ({ ...current, [field]: undefined, submit: undefined }));
  };

  const focusInvalidMappingField = (errors: MappingErrors) => {
    window.requestAnimationFrame(() => {
      if (errors.repo) mappingRepoRef.current?.focus();
      else if (errors.dir) directoryRef.current?.focus();
      else if (errors.alias) aliasRef.current?.focus();
    });
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (scopeBusy) return;
    const mapping: SkillMap = {
      repo: repo.trim(),
      dir: dir.trim(),
      alias: alias.trim(),
    };
    const errors = validateMapping(mapping);
    if (Object.keys(errors).length > 0) {
      setMappingErrors(errors);
      focusInvalidMappingField(errors);
      return;
    }

    setMappingErrors({});
    const saved = await updateDraft(scope, (manifest) => ({
      ...manifest,
      maps: [
        ...manifest.maps.filter((item) => item.alias !== mapping.alias),
        mapping,
      ],
      disables: manifest.disables.filter((item) => item.alias !== mapping.alias),
    }));
    if (saved) {
      setDir("skills/");
      setAlias("");
    } else {
      setMappingErrors({
        submit: "The mapping could not be saved. Review the workspace error and try again.",
      });
    }
  };

  const toggleDisabled = async (row: SkillRow, enabled: boolean) => {
    if (enabled) {
      const disableScope = row.disableScope;
      if (!disableScope || isScopeBusy(disableScope)) return;
      await updateDraft(disableScope, (manifest) => ({
        ...manifest,
        disables: manifest.disables.filter((item) => item.alias !== row.mapping.alias),
      }));
      return;
    }

    if (isScopeBusy("local")) return;
    await updateDraft("local", (manifest) => ({
      ...manifest,
      maps: manifest.maps.filter((item) => item.alias !== row.mapping.alias),
      disables: [
        ...manifest.disables.filter((item) => item.alias !== row.mapping.alias),
        { alias: row.mapping.alias },
      ],
    }));
  };

  const removeMap = async (row: SkillRow) => {
    if (isScopeBusy(row.mapScope)) return;
    const lower = mappingBelow(workspace, row.mapping.alias, row.mapScope);
    await updateDraft(row.mapScope, (manifest) => ({
      ...manifest,
      maps: manifest.maps.filter((item) => item.alias !== row.mapping.alias),
      disables: lower
        ? [
            ...manifest.disables.filter((item) => item.alias !== row.mapping.alias),
            { alias: row.mapping.alias },
          ]
        : manifest.disables.filter((item) => item.alias !== row.mapping.alias),
    }));
  };

  const invalidateDiscovery = () => {
    discoveryRequest.current += 1;
    setDiscovery(null);
    setDiscoverError(null);
    setDiscovering(false);
  };

  const chooseDiscoverRepo = (path: string) => {
    invalidateDiscovery();
    setDiscoverRepo(path);
    const selected = workspace.effective.repos.find((item) => item.path === path);
    setDiscoverVersion(selected?.version ?? "");
    setDiscoverSource(selected?.source?.url ?? "");
  };

  const discover = async (event: FormEvent) => {
    event.preventDefault();
    const tuple = discoveryTuple(discoverRepo, discoverVersion, discoverSource);
    if (!tuple.repository) {
      setDiscoverError("Select a repository before discovering skills.");
      return;
    }

    const requestID = discoveryRequest.current + 1;
    discoveryRequest.current = requestID;
    setDiscovering(true);
    setDiscovery(null);
    setDiscoverError(null);
    try {
      const job = await runOperationAndWait({
        type: "skill-discovery",
        repo: tuple.repository,
        query: tuple.version || undefined,
        source: tuple.source ? { url: tuple.source } : undefined,
      });
      if (discoveryRequest.current !== requestID) return;
      if (!job) {
        setDiscoverError(
          "Discovery did not complete. Check repository access and the selected version, then retry.",
        );
        return;
      }
      if (!Array.isArray(job.result)) {
        setDiscoverError("Discovery returned an unexpected response. Retry or review the job details.");
        return;
      }
      setDiscovery({ tuple, results: normalizeDiscoveryResults(job.result) });
    } catch {
      if (discoveryRequest.current === requestID) {
        setDiscoverError(
          "Discovery did not complete. Check repository access and the selected version, then retry.",
        );
      }
    } finally {
      if (discoveryRequest.current === requestID) setDiscovering(false);
    }
  };

  const prepareMapping = (result: DiscoveryResult, tuple: DiscoveryTuple) => {
    setRepo(tuple.repository);
    setDir(result.dir);
    setAlias(skillAlias(result.name || result.dir));
    setMappingErrors({});
    window.requestAnimationFrame(() => {
      mappingFormRef.current?.scrollIntoView?.({ behavior: "smooth", block: "center" });
      aliasRef.current?.focus();
      aliasRef.current?.select();
    });
  };

  return (
    <section aria-labelledby="skills-title">
      <PanelHeading
        id="skills-title"
        eyebrow="Projection"
        title="Skills"
        description="Map any directory containing a SKILL.md to a stable local alias, then decide which ones should be projected."
      />

      <div className="grid gap-4 xl:grid-cols-[1fr_340px]">
        <Card>
          <CardHeader>
            <div className="flex items-center justify-between gap-4">
              <div>
                <h2 className="text-sm font-extrabold">Mapped skills</h2>
                <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                  Aliases are the names agents see on this machine.
                </p>
              </div>
              <Badge tone="info">{rows.length} mapped</Badge>
            </div>
          </CardHeader>
          <CardContent>
            {rows.length === 0 ? (
              <EmptyState>Discover a repository or add your first mapping.</EmptyState>
            ) : (
              <div className="space-y-2">
                {rows.map((row) => {
                  const { mapping, enabled } = row;
                  const skill = discovered.find((item) => item.alias === mapping.alias);
                  const toggleScope = enabled ? "local" : row.disableScope;
                  return (
                    <article
                      key={mapping.alias}
                      className="grid gap-3 rounded-xl border border-[var(--border)] bg-[var(--background)] p-3.5 sm:grid-cols-[auto_minmax(0,1fr)_auto] sm:items-center"
                    >
                      <span className="grid size-9 place-items-center rounded-lg bg-[var(--accent-soft)] text-[var(--accent-strong)]">
                        <Sparkles className="size-4" />
                      </span>
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <h3 className="font-bold">{mapping.alias}</h3>
                          <Badge tone={enabled ? "good" : "neutral"}>
                            {enabled ? "enabled" : "disabled"}
                          </Badge>
                          {skill?.linked && <Badge tone="info">linked</Badge>}
                        </div>
                        <p className="mt-1 truncate font-mono text-[11px] text-[var(--faint-foreground)]">
                          {mapping.repo} / {mapping.dir}
                        </p>
                      </div>
                      <div className="flex items-center justify-between gap-2 sm:justify-end">
                        <Switch
                          checked={enabled}
                          disabled={!toggleScope || isScopeBusy(toggleScope)}
                          onCheckedChange={(next) => void toggleDisabled(row, next)}
                          aria-label={`${enabled ? "Disable" : "Enable"} ${mapping.alias}`}
                        />
                        <Button
                          size="icon"
                          variant="ghost"
                          disabled={isScopeBusy(row.mapScope)}
                          aria-label={`Remove mapping ${mapping.alias}`}
                          onClick={() => void removeMap(row)}
                        >
                          <Trash2 className="size-4" />
                        </Button>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}

            {stagedChanges.length > 0 && (
              <section
                aria-labelledby="staged-skill-changes-title"
                className="mt-4 rounded-xl border border-[var(--accent-border)] bg-[var(--accent-soft)] p-4"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 id="staged-skill-changes-title" className="text-sm font-extrabold">
                      Staged skill changes
                    </h3>
                    <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                      These changes remain in memory until their layer is applied.
                    </p>
                  </div>
                  <Badge tone="warn">{stagedChanges.length} pending</Badge>
                </div>
                <ul className="mt-3 space-y-2">
                  {stagedChanges.map((change) => (
                    <li
                      key={change.key}
                      className="flex min-w-0 flex-wrap items-center gap-2 rounded-lg border border-[var(--accent-border)] bg-[var(--surface)] px-3 py-2"
                    >
                      <Badge tone={change.kind === "mapping removed" ? "danger" : "warn"}>
                        {change.kind}
                      </Badge>
                      <span className="min-w-0 flex-1 truncate font-mono text-xs font-bold">
                        {change.alias}
                      </span>
                      <Badge>{change.scope}</Badge>
                      {change.detail && (
                        <span className="w-full truncate font-mono text-[10px] text-[var(--faint-foreground)] sm:w-auto">
                          {change.detail}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </CardContent>
        </Card>

        <div className="space-y-4">
          <Card>
            <CardHeader>
              <div className="flex items-center gap-2">
                <FolderSearch2 className="size-4 text-[var(--accent-strong)]" />
                <h2 className="text-sm font-extrabold">Discover a repository</h2>
              </div>
              <p className="mt-1 text-xs leading-5 text-[var(--muted-foreground)]">
                Results stay bound to this exact repository, version, and Git source.
              </p>
            </CardHeader>
            <CardContent>
              <form className="space-y-3" onSubmit={(event) => void discover(event)}>
                <div>
                  <Label htmlFor="discover-repo">Repository</Label>
                  <select
                    id="discover-repo"
                    value={discoverRepo}
                    onChange={(event) => chooseDiscoverRepo(event.target.value)}
                    required
                    className="h-10 w-full rounded-lg border border-[var(--border)] bg-[var(--background)] px-3 text-sm outline-none focus:ring-2 focus:ring-[var(--ring-soft)]"
                  >
                    <option value="">Select a repository</option>
                    {workspace.effective.repos.map((item) => (
                      <option key={item.path} value={item.path}>{item.path}</option>
                    ))}
                  </select>
                </div>
                <div className="grid grid-cols-2 gap-2">
                  <div>
                    <Label htmlFor="discover-version">Version</Label>
                    <Input
                      id="discover-version"
                      value={discoverVersion}
                      onChange={(event) => {
                        invalidateDiscovery();
                        setDiscoverVersion(event.target.value);
                      }}
                      placeholder="v1.2.0"
                    />
                  </div>
                  <div>
                    <Label htmlFor="discover-source">Git URL or path</Label>
                    <Input
                      id="discover-source"
                      value={discoverSource}
                      onChange={(event) => {
                        invalidateDiscovery();
                        setDiscoverSource(event.target.value);
                      }}
                      placeholder="https://…"
                    />
                  </div>
                </div>
                <Button
                  type="submit"
                  variant="secondary"
                  className="w-full"
                  disabled={!discoverRepo || discovering}
                  aria-busy={discovering}
                >
                  {discovering ? <RefreshCw className="size-4 animate-spin" /> : <FolderSearch2 className="size-4" />}
                  {discovering ? "Scanning…" : "Discover skills"}
                </Button>
              </form>

              {discoverError && (
                <p role="alert" className="mt-3 rounded-lg bg-[var(--danger-soft)] px-3 py-2 text-xs font-semibold text-[var(--danger)]">
                  {discoverError}
                </p>
              )}

              {activeDiscovery && (
                <div className="mt-4 border-t border-[var(--border)] pt-4">
                  <p className="mb-2 truncate text-[10px] font-semibold text-[var(--faint-foreground)]">
                    Results for {activeDiscovery.tuple.repository}@{activeDiscovery.tuple.version || "declared version"}
                  </p>
                  {activeDiscovery.results.length === 0 ? (
                    <p role="status" className="rounded-lg bg-[var(--background)] p-3 text-xs text-[var(--muted-foreground)]">
                      No SKILL.md directories were found for this source and version.
                    </p>
                  ) : (
                    <div className="space-y-2">
                      {activeDiscovery.results.map((result) => (
                        <div key={result.dir} className="rounded-lg bg-[var(--background)] p-2.5">
                          <div className="flex items-start justify-between gap-2">
                            <div className="min-w-0">
                              <p className="truncate text-xs font-extrabold">{result.name || result.dir}</p>
                              <p className="truncate font-mono text-[10px] text-[var(--faint-foreground)]">{result.dir}</p>
                            </div>
                            {!result.error && (
                              <Button
                                size="sm"
                                variant="ghost"
                                onClick={() => prepareMapping(result, activeDiscovery.tuple)}
                              >
                                Map
                              </Button>
                            )}
                          </div>
                          {(result.error || result.description) && (
                            <p className={`mt-1 text-[10px] ${result.error ? "text-[var(--danger)]" : "text-[var(--muted-foreground)]"}`}>
                              {result.error || result.description}
                            </p>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <div className="flex items-center gap-2">
                <Link2 className="size-4 text-[var(--accent-strong)]" />
                <h2 className="text-sm font-extrabold">Stage a mapping</h2>
              </div>
            </CardHeader>
            <CardContent>
              <form ref={mappingFormRef} className="space-y-3" onSubmit={(event) => void save(event)} noValidate>
                <div>
                  <Label htmlFor="skill-repo">Repository</Label>
                  <select
                    ref={mappingRepoRef}
                    id="skill-repo"
                    value={repo}
                    onChange={(event) => {
                      setRepo(event.target.value);
                      clearMappingError("repo");
                    }}
                    aria-invalid={Boolean(mappingErrors.repo)}
                    aria-describedby={mappingErrors.repo ? "skill-repo-error" : undefined}
                    required
                    className="h-10 w-full rounded-lg border border-[var(--border)] bg-[var(--background)] px-3 text-sm outline-none focus:ring-2 focus:ring-[var(--ring-soft)]"
                  >
                    <option value="">Select a repository</option>
                    {workspace.effective.repos.map((item) => (
                      <option key={item.path} value={item.path}>{item.path}</option>
                    ))}
                  </select>
                  {mappingErrors.repo && <FieldError id="skill-repo-error">{mappingErrors.repo}</FieldError>}
                </div>
                <div>
                  <Label htmlFor="skill-dir">Directory</Label>
                  <Input
                    ref={directoryRef}
                    id="skill-dir"
                    value={dir}
                    onChange={(event) => {
                      setDir(event.target.value);
                      clearMappingError("dir");
                    }}
                    placeholder="skills/review"
                    aria-invalid={Boolean(mappingErrors.dir)}
                    aria-describedby={`skill-dir-help${mappingErrors.dir ? " skill-dir-error" : ""}`}
                    required
                  />
                  <p id="skill-dir-help" className="mt-1.5 text-[11px] leading-4 text-[var(--faint-foreground)]">
                    Relative to the repository root. Use <strong>.</strong> when SKILL.md is at the root.
                  </p>
                  {mappingErrors.dir && <FieldError id="skill-dir-error">{mappingErrors.dir}</FieldError>}
                </div>
                <div>
                  <Label htmlFor="skill-alias">Alias</Label>
                  <Input
                    ref={aliasRef}
                    id="skill-alias"
                    value={alias}
                    onChange={(event) => {
                      setAlias(event.target.value);
                      clearMappingError("alias");
                    }}
                    placeholder="code-review"
                    aria-invalid={Boolean(mappingErrors.alias)}
                    aria-describedby={`skill-alias-help${mappingErrors.alias ? " skill-alias-error" : ""}`}
                    required
                  />
                  <p id="skill-alias-help" className="mt-1.5 text-[11px] leading-4 text-[var(--faint-foreground)]">
                    Lowercase letters, digits, and single hyphens. This is the skill folder name agents see.
                  </p>
                  {mappingErrors.alias && <FieldError id="skill-alias-error">{mappingErrors.alias}</FieldError>}
                </div>
                <div>
                  <Label htmlFor="skill-scope">Configuration layer</Label>
                  <select
                    id="skill-scope"
                    value={scope}
                    onChange={(event) => {
                      setScope(event.target.value as Scope);
                      setMappingErrors((current) => ({ ...current, submit: undefined }));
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
                  className="w-full"
                  disabled={scopeBusy || workspace.effective.repos.length === 0}
                >
                  <Plus className="size-4" />
                  {scopeBusy ? "Draft busy…" : "Add to draft"}
                </Button>
              </form>
              {mappingErrors.submit && (
                <p role="alert" className="mt-3 rounded-lg bg-[var(--danger-soft)] px-3 py-2 text-xs font-semibold text-[var(--danger)]">
                  {mappingErrors.submit}
                </p>
              )}
              {workspace.effective.repos.length === 0 && (
                <p className="mt-3 flex items-center gap-1.5 text-xs text-[var(--warn)]">
                  <Ban className="size-3.5" /> Add a repository first.
                </p>
              )}
            </CardContent>
          </Card>
        </div>
      </div>
    </section>
  );
}

function FieldError({ id, children }: { id: string; children: string }) {
  return <p id={id} role="alert" className="mt-1.5 text-xs font-semibold text-[var(--danger)]">{children}</p>;
}

function discoveryTuple(repository: string, version: string, source: string): DiscoveryTuple {
  return { repository: repository.trim(), version: version.trim(), source: source.trim() };
}

function sameDiscoveryTuple(left: DiscoveryTuple, right: DiscoveryTuple) {
  return left.repository === right.repository && left.version === right.version && left.source === right.source;
}

function normalizeDiscoveryResults(result: unknown[]): DiscoveryResult[] {
  return result.filter((item): item is DiscoveryResult =>
    Boolean(item) && typeof item === "object" && typeof (item as { dir?: unknown }).dir === "string",
  );
}

function validateMapping(mapping: SkillMap): MappingErrors {
  const errors: MappingErrors = {};
  if (!mapping.repo) errors.repo = "Select the repository that owns this skill directory.";
  const directoryProblem = validateDirectory(mapping.dir);
  if (directoryProblem) errors.dir = directoryProblem;
  if (!mapping.alias) errors.alias = "Enter an alias for the projected skill.";
  else if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(mapping.alias)) {
    errors.alias = "Use lowercase letters, digits, and single hyphens only.";
  }
  return errors;
}

function validateDirectory(value: string) {
  const normalized = value.trim().replaceAll("\\", "/");
  if (!normalized) return "Enter a directory relative to the repository root.";
  if (normalized.startsWith("/") || /^[a-zA-Z]:\//.test(normalized)) {
    return "Use a relative directory inside the repository, not an absolute path.";
  }
  let depth = 0;
  for (const segment of normalized.split("/")) {
    if (!segment || segment === ".") continue;
    if (segment === "..") {
      if (depth === 0) return "The directory cannot escape the repository root.";
      depth -= 1;
    } else {
      depth += 1;
    }
  }
  return null;
}

function skillAlias(value: string) {
  return value
    .split("/")
    .filter(Boolean)
    .at(-1)!
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function skillDraftChanges(
  workspace: Workspace,
  drafts: Partial<Record<Scope, Draft | null>>,
): SkillDraftChange[] {
  const changes: SkillDraftChange[] = [];
  for (const scope of ["repo", "local", "user"] as const) {
    const draft = drafts[scope];
    if (!draft) continue;
    const base = workspace.layers[scope]?.manifest;
    const beforeMaps = new Map((base?.maps ?? []).map((mapping) => [mapping.alias, mapping]));
    const afterMaps = new Map(draft.manifest.maps.map((mapping) => [mapping.alias, mapping]));
    const aliases = [...new Set([...beforeMaps.keys(), ...afterMaps.keys()])].sort();
    for (const alias of aliases) {
      const before = beforeMaps.get(alias);
      const after = afterMaps.get(alias);
      const kind = !before
        ? "mapping added"
        : !after
          ? "mapping removed"
          : before.repo !== after.repo || before.dir !== after.dir
            ? "mapping updated"
            : null;
      if (!kind) continue;
      changes.push({
        key: `${scope}:map:${alias}`,
        scope,
        alias,
        kind,
        detail: after ? `${after.repo} / ${after.dir}` : undefined,
      });
    }

    const beforeDisables = new Set((base?.disables ?? []).map((disable) => disable.alias));
    const afterDisables = new Set(draft.manifest.disables.map((disable) => disable.alias));
    for (const alias of [...new Set([...beforeDisables, ...afterDisables])].sort()) {
      if (beforeDisables.has(alias) === afterDisables.has(alias)) continue;
      changes.push({
        key: `${scope}:disable:${alias}`,
        scope,
        alias,
        kind: afterDisables.has(alias) ? "disabled" : "enabled",
      });
    }
  }
  return changes;
}

const scopePrecedence: Scope[] = ["user", "repo", "local"];

function visibleSkillRows(workspace: Workspace): SkillRow[] {
  const rows = new Map<string, SkillRow>();
  for (const mapping of workspace.effective.maps) {
    rows.set(mapping.alias, {
      mapping,
      mapScope: workspace.provenance?.[`map:${mapping.alias}`]?.scope ?? "repo",
      enabled: true,
    });
  }
  for (const disable of workspace.effective.disables) {
    const disableScope = workspace.provenance?.[`disable:${disable.alias}`]?.scope;
    if (!disableScope) continue;
    const source = mappingBelow(workspace, disable.alias, disableScope);
    if (!source) continue;
    rows.set(disable.alias, {
      mapping: source.mapping,
      mapScope: source.scope,
      enabled: false,
      disableScope,
    });
  }
  return [...rows.values()].sort((left, right) => left.mapping.alias.localeCompare(right.mapping.alias));
}

function mappingBelow(
  workspace: Workspace,
  alias: string,
  upperScope: Scope,
): { mapping: SkillMap; scope: Scope } | undefined {
  const upper = scopePrecedence.indexOf(upperScope);
  for (let index = upper - 1; index >= 0; index -= 1) {
    const scope = scopePrecedence[index];
    const mapping = workspace.layers[scope]?.manifest.maps.find((item) => item.alias === alias);
    if (mapping) return { mapping, scope };
  }
  return undefined;
}
