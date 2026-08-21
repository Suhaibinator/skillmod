"use client";

import { FormEvent, useState } from "react";
import {
  Ban,
  ChevronDown,
  CheckCircle2,
  CloudDownload,
  FileDiff,
  ListRestart,
  LoaderCircle,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Trash2,
  XCircle,
} from "lucide-react";

import { EmptyState, PanelHeading } from "@/components/panels/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Input, Label } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import type { SkillmodController } from "@/hooks/use-skillmod";
import type { ApplyRequest, Job, OperationRequest, OperationType } from "@/lib/models";
import { formatTime } from "@/lib/utils";

const operations: {
  type: OperationType;
  title: string;
  description: string;
  icon: typeof RefreshCw;
  confirm?: boolean;
}[] = [
  { type: "sync", title: "Sync", description: "Resolve, cache, and project skills", icon: RefreshCw },
  { type: "download", title: "Download", description: "Warm the verified snapshot cache", icon: CloudDownload },
  { type: "verify", title: "Verify", description: "Check sums, cache, and projections", icon: ShieldCheck },
  { type: "update-check", title: "Updates", description: "Find newer compatible versions", icon: Sparkles },
  { type: "tidy", title: "Tidy", description: "Prune unused repos and checksums", icon: Trash2, confirm: true },
];

export function OperationsPanel({ controller }: { controller: SkillmodController }) {
  const {
    workspace,
    drafts,
    jobs,
    runOperation,
    applyDraft,
    loadJob,
    cancelJob,
    runSettings,
    updateRunSettings,
    editorDirtyScopes,
    isScopeBusy,
    busy,
  } = controller;
  const [confirmTidy, setConfirmTidy] = useState(false);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [diffRepo, setDiffRepo] = useState("");
  const [diffFrom, setDiffFrom] = useState("");
  const [diffTo, setDiffTo] = useState("latest");
  const [diffSource, setDiffSource] = useState("");
  if (!workspace) return null;

  const availableAgents = workspace.agents ?? [];
  const detectedAgentIDs = availableAgents
    .filter((agent) => agent.detected !== false)
    .map((agent) => agent.name);
  const agentIDs = runSettings.agents ?? detectedAgentIDs;
  const dirtyScopes = (["repo", "local", "user"] as const).filter(
    (scope) => editorDirtyScopes[scope],
  );
  const queued = jobs.filter((job) => job.status === "queued" || job.status === "running");

  const execute = (type: OperationType) => {
    if (type === "tidy") {
      setConfirmTidy(true);
      return;
    }
    void runOperation({ type });
  };

  const chooseDiffRepo = (path: string) => {
    setDiffRepo(path);
    const selected = workspace.effective.repos.find((repo) => repo.path === path);
    setDiffFrom(selected?.version ?? "");
    setDiffSource(selected?.source?.url ?? "");
  };

  const runDiff = (event: FormEvent) => {
    event.preventDefault();
    if (!diffRepo || !diffTo.trim()) return;
    void runOperation({
      type: "diff",
      repo: diffRepo,
      from: diffFrom.trim() || undefined,
      to: diffTo.trim(),
      source: diffSource.trim() ? { url: diffSource.trim() } : undefined,
      content: true,
    });
  };

  const retryJob = async (job: Job) => {
    const detail = job.request ? job : await loadJob(job.id);
    if (!detail) return;
    const request = retryRequest(detail);
    if (request) void runOperation(request);
  };

  const toggleExpanded = async (job: Job) => {
    if (expanded === job.id) {
      setExpanded(null);
      return;
    }
    setExpanded(job.id);
    await loadJob(job.id);
  };

  return (
    <section aria-labelledby="operations-title">
      <PanelHeading
        eyebrow="Command center"
        title="Operations"
        description="Run the same structured workflows as the CLI. Jobs execute one at a time and remain visible for this UI session."
        action={
          queued.length > 0 ? (
            <Badge tone="info">
              <LoaderCircle className="size-3 animate-spin" />
              {queued.length} active
            </Badge>
          ) : (
            <Badge tone="good">Queue idle</Badge>
          )
        }
      />

      <div className="grid grid-cols-[minmax(0,1fr)] gap-4 min-[1360px]:grid-cols-[minmax(0,1fr)_320px]">
        <div className="order-2 min-w-0 space-y-4 min-[1360px]:order-1">
          <div className="grid grid-cols-2 gap-3 xl:grid-cols-3">
            {operations.map((operation) => {
              const Icon = operation.icon;
              const blockedByUnsavedText =
                operation.type === "update-check" && dirtyScopes.length > 0;
              return (
                <button
                  key={operation.type}
                  type="button"
                  onClick={() => execute(operation.type)}
                  disabled={
                    busy === `operation:${operation.type}` || blockedByUnsavedText
                  }
                  aria-describedby={
                    blockedByUnsavedText ? "operation-unsaved-editor-help" : undefined
                  }
                  className="group min-h-32 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-3 text-left outline-none transition hover:-translate-y-0.5 hover:border-[var(--border-strong)] hover:shadow-lg hover:shadow-slate-900/5 focus-visible:ring-2 focus-visible:ring-[var(--ring)] disabled:pointer-events-none disabled:opacity-50 sm:p-4"
                >
                  <span className="grid size-9 place-items-center rounded-xl bg-[var(--surface-hover)] transition group-hover:bg-[var(--accent-soft)] group-hover:text-[var(--accent-strong)]">
                    <Icon className="size-4" />
                  </span>
                  <span className="mt-4 block text-sm font-extrabold">{operation.title}</span>
                  <span className="mt-1 block text-xs leading-5 text-[var(--muted-foreground)]">
                    {operation.description}
                  </span>
                </button>
              );
            })}
          </div>
          {dirtyScopes.length > 0 && (
            <p
              id="operation-unsaved-editor-help"
              className="rounded-xl border border-amber-700/20 bg-[var(--warn-soft)] px-3 py-2 text-xs font-semibold text-[var(--warn)]"
            >
              Save unsaved manifest text in Overrides before checking for updates or applying its draft.
            </p>
          )}

          <Card>
            <CardHeader>
              <div className="flex items-center gap-2">
                <FileDiff className="size-4 text-[var(--accent-strong)]" />
                <h2 className="text-sm font-extrabold">Compare repository versions</h2>
              </div>
              <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                Resolve two immutable snapshots and inspect their file-level changes.
              </p>
            </CardHeader>
            <CardContent>
              <form className="grid gap-3 sm:grid-cols-2 xl:grid-cols-[1.5fr_1fr_1fr]" onSubmit={runDiff}>
                <div className="sm:col-span-2 xl:col-span-1">
                  <Label htmlFor="diff-repo">Repository</Label>
                  <select
                    id="diff-repo"
                    value={diffRepo}
                    onChange={(event) => chooseDiffRepo(event.target.value)}
                    required
                    className="h-10 w-full rounded-lg border border-[var(--border)] bg-[var(--background)] px-3 text-sm outline-none focus:ring-2 focus:ring-[var(--ring-soft)]"
                  >
                    <option value="">Select a repository</option>
                    {workspace.effective.repos.map((repo) => (
                      <option key={repo.path} value={repo.path}>
                        {repo.path}
                      </option>
                    ))}
                  </select>
                </div>
                <div>
                  <Label htmlFor="diff-from">From</Label>
                  <Input
                    id="diff-from"
                    value={diffFrom}
                    onChange={(event) => setDiffFrom(event.target.value)}
                    placeholder="current pin"
                  />
                </div>
                <div>
                  <Label htmlFor="diff-to">To</Label>
                  <Input
                    id="diff-to"
                    value={diffTo}
                    onChange={(event) => setDiffTo(event.target.value)}
                    placeholder="v2.0.0 or latest"
                    required
                  />
                </div>
                <div className="sm:col-span-2 xl:col-span-2">
                  <Label htmlFor="diff-source">Git URL or path</Label>
                  <Input
                    id="diff-source"
                    value={diffSource}
                    onChange={(event) => setDiffSource(event.target.value)}
                    placeholder="Uses the declared source when empty"
                  />
                </div>
                <div className="flex items-end">
                  <Button
                    type="submit"
                    variant="secondary"
                    className="w-full"
                    disabled={!diffRepo || !diffTo.trim() || busy === "operation:diff"}
                  >
                    <FileDiff className="size-4" />
                    Queue diff
                  </Button>
                </div>
              </form>
            </CardContent>
          </Card>

          <Card>
            <CardHeader className="flex-row items-center justify-between">
              <div>
                <h2 id="job-history-title" tabIndex={-1} className="text-sm font-extrabold outline-none">Job history</h2>
                <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                  The latest 100 jobs are retained until this process exits.
                </p>
              </div>
              <Badge>{jobs.length}</Badge>
            </CardHeader>
            <CardContent>
              {jobs.length === 0 ? (
                <EmptyState>Choose an operation to create the first job.</EmptyState>
              ) : (
                <div className="space-y-2">
                  {jobs.map((job) => (
                    <JobRow
                      key={job.id}
                      job={job}
                      expanded={expanded === job.id}
                      onExpand={() => void toggleExpanded(job)}
                      onCancel={() => void cancelJob(job.id)}
                      onRetry={() => void retryJob(job)}
                    />
                  ))}
                </div>
              )}
            </CardContent>
          </Card>
        </div>

        <div className="order-1 min-w-0 space-y-4 min-[1360px]:order-2">
          <Card>
            <CardHeader>
              <h2 className="text-sm font-extrabold">Run settings</h2>
              <p className="mt-1 text-xs leading-5 text-[var(--muted-foreground)]">
                Compatible settings are reused across operations and draft applies started in this UI.
              </p>
            </CardHeader>
            <CardContent className="space-y-4">
              <SettingRow
                title="Offline"
                description="Use cached snapshots only"
                checked={Boolean(runSettings.offline)}
                onChange={(checked) => updateRunSettings({ offline: checked })}
              />
              <SettingRow
                title="Frozen"
                description="Reject manifest or sum changes"
                checked={Boolean(runSettings.frozen)}
                onChange={(checked) => updateRunSettings({ frozen: checked })}
              />
              {availableAgents.length > 0 && (
                <fieldset className="border-t border-[var(--border)] pt-4">
                  <div className="mb-2 flex items-center justify-between gap-2">
                    <legend className="text-xs font-extrabold">Target agents</legend>
                    {runSettings.agents !== undefined && (
                      <button
                        type="button"
                        onClick={() => updateRunSettings({ agents: undefined })}
                        className="text-[10px] font-bold text-[var(--accent-strong)] underline-offset-2 hover:underline"
                      >
                        Use automatic
                      </button>
                    )}
                  </div>
                  <p className="mb-2 text-[10px] leading-4 text-[var(--muted-foreground)]">
                    Automatic selection follows the current workspace and installed agents.
                  </p>
                  <div className="space-y-2">
                    {availableAgents.map((agent) => {
                      const checked = agentIDs.includes(agent.name);
                      return (
                        <label
                          key={agent.name}
                          className="flex cursor-pointer items-center justify-between gap-3 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-hover)]"
                        >
                          <span>
                            <span className="flex items-center gap-2 text-xs font-bold">
                              {agent.name}
                              <span className="text-[9px] font-semibold uppercase tracking-wide text-[var(--faint-foreground)]">
                                {agent.detected === false ? "optional" : "automatic"}
                              </span>
                            </span>
                            {agent.path && (
                              <span className="block max-w-48 truncate font-mono text-[10px] text-[var(--faint-foreground)]">
                                {agent.path}
                              </span>
                            )}
                          </span>
                          <input
                            type="checkbox"
                            checked={checked}
                            disabled={checked && agentIDs.length === 1}
                            onChange={(event) => {
                              const baseline = runSettings.agents ?? detectedAgentIDs;
                              updateRunSettings({
                                agents: event.target.checked
                                  ? [...new Set([...baseline, agent.name])]
                                  : baseline.filter((id) => id !== agent.name),
                              });
                            }}
                            className="size-4 accent-[var(--accent)] disabled:cursor-not-allowed disabled:opacity-50"
                          />
                        </label>
                      );
                    })}
                  </div>
                </fieldset>
              )}
            </CardContent>
          </Card>

          {(["repo", "local", "user"] as const).some((scope) => drafts[scope]) && (
            <Card className="border-[var(--accent-border)]">
              <CardHeader>
                <h2 id="ready-to-apply" tabIndex={-1} className="text-sm font-extrabold outline-none">Ready to apply</h2>
                <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                  Apply a validated draft and sync with these run settings.
                </p>
              </CardHeader>
              <CardContent className="space-y-2">
                {(["repo", "local", "user"] as const).map(
                  (scope) =>
                    drafts[scope] && (
                      <Button
                        key={scope}
                        variant="secondary"
                        className="w-full justify-between capitalize"
                        onClick={() => void applyDraft(scope, {})}
                        disabled={isScopeBusy(scope) || editorDirtyScopes[scope]}
                      >
                        <span>
                          {scope} draft
                          {editorDirtyScopes[scope] && (
                            <span className="ml-2 text-[10px] normal-case text-[var(--warn)]">
                              Save text first
                            </span>
                          )}
                        </span>
                        <ListRestart className="size-4" />
                      </Button>
                    ),
                )}
              </CardContent>
            </Card>
          )}
        </div>
      </div>

      <ConfirmDialog
        open={confirmTidy}
        onOpenChange={setConfirmTidy}
        title="Tidy this workspace?"
        description="Tidy removes unused repository declarations, stale replacements, and obsolete checksum entries after validating the effective workspace."
        confirmLabel="Queue tidy"
        danger
        onConfirm={() => runOperation({ type: "tidy", confirmed: true })}
      />
    </section>
  );
}

function SettingRow({
  title,
  description,
  checked,
  onChange,
}: {
  title: string;
  description: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-3">
      <div>
        <p className="text-xs font-extrabold">{title}</p>
        <p className="text-xs text-[var(--muted-foreground)]">{description}</p>
      </div>
      <Switch checked={checked} onCheckedChange={onChange} aria-label={title} />
    </div>
  );
}

function JobRow({
  job,
  expanded,
  onExpand,
  onCancel,
  onRetry,
}: {
  job: Job;
  expanded: boolean;
  onExpand: () => void;
  onCancel: () => void;
  onRetry: () => void;
}) {
  const active = job.status === "running" || job.status === "queued";
  const StatusIcon =
    job.status === "succeeded"
      ? CheckCircle2
      : job.status === "failed"
        ? XCircle
        : job.status === "cancelled"
          ? Ban
          : LoaderCircle;
  const tone =
    job.status === "succeeded"
      ? "good"
      : job.status === "failed"
        ? "danger"
        : job.status === "running"
          ? "info"
          : job.status === "cancelled"
            ? "warn"
            : "neutral";

  return (
    <div className="min-w-0 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--background)]">
      <div className="flex min-w-0 flex-wrap items-center gap-3 p-3 sm:flex-nowrap">
        <StatusIcon className={`size-4 shrink-0 ${active ? "animate-spin" : ""}`} />
        <button
          type="button"
          onClick={onExpand}
          aria-expanded={expanded}
          aria-controls={`job-details-${job.id}`}
          className="min-w-0 flex-1 overflow-hidden text-left outline-none focus-visible:ring-2 focus-visible:ring-[var(--ring)]"
        >
          <span className="flex flex-wrap items-center gap-2">
            <span className="text-xs font-extrabold capitalize">{job.type.replaceAll("-", " ")}</span>
            <Badge tone={tone}>{job.status}</Badge>
          </span>
          <span className="mt-1 block truncate text-[11px] text-[var(--muted-foreground)]">
            {job.status === "failed"
              ? "Open for failure details"
              : job.message || job.phase || `Job ${job.id}`} · {formatTime(job.createdAt)}
          </span>
        </button>
        <ChevronDown
          aria-hidden="true"
          className={`size-4 shrink-0 text-[var(--faint-foreground)] transition-transform ${
            expanded ? "rotate-180" : ""
          }`}
        />
        {active && (
          <Button size="sm" variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        )}
        {job.status === "failed" && retryRequest(job) && (
          <Button size="sm" variant="secondary" onClick={onRetry}>
            <RefreshCw className="size-3.5" />
            Retry
          </Button>
        )}
      </div>
      {expanded && (
        <div id={`job-details-${job.id}`} className="border-t border-[var(--border)]">
          {job.error && (
            <div role="alert" className="border-b border-red-900/30 bg-[var(--danger-soft)] p-3 text-xs text-[var(--danger)]">
              <p className="font-bold">{job.error.message}</p>
              {job.error.code && <p className="mt-1 font-mono text-[10px]">{job.error.code}</p>}
            </div>
          )}
          {job.result !== undefined && (
            <div>
              <JobResultSummary job={job} />
              <p className="bg-slate-900 px-3 pt-3 text-[10px] font-bold uppercase tracking-wider text-slate-400">Result</p>
              <pre className="max-h-64 overflow-auto bg-slate-950 p-3 text-[10px] leading-5 text-slate-300">
                {JSON.stringify(job.result, null, 2)}
              </pre>
            </div>
          )}
          {job.logs && job.logs.length > 0 && (
            <div className="border-t border-slate-800">
              <p className="bg-slate-900 px-3 pt-3 text-[10px] font-bold uppercase tracking-wider text-slate-400">Log</p>
              <pre className="max-h-64 overflow-auto bg-slate-950 p-3 text-[10px] leading-5 text-slate-300">
                {job.logs.join("\n")}
              </pre>
            </div>
          )}
          {job.result === undefined && (!job.logs || job.logs.length === 0) && !job.error && (
            <p className="bg-slate-950 p-3 text-[10px] text-slate-300">No job output yet.</p>
          )}
        </div>
      )}
    </div>
  );
}

function JobResultSummary({ job }: { job: Job }) {
  if (!job.result || typeof job.result !== "object") return null;

  if (job.type === "diff") {
    const result = job.result as {
      fromVersion?: string;
      toVersion?: string;
      changes?: { path?: string; status?: string }[];
    };
    const changes = Array.isArray(result.changes) ? result.changes : [];
    return (
      <div className="bg-[var(--surface)] p-3 text-xs">
        <p className="font-extrabold">
          {result.fromVersion || "current"} → {result.toVersion || "target"}
          <span className="ml-2 font-semibold text-[var(--muted-foreground)]">
            {changes.length} changed {changes.length === 1 ? "file" : "files"}
          </span>
        </p>
        {changes.length > 0 && (
          <ul className="mt-2 space-y-1">
            {changes.slice(0, 8).map((change, index) => (
              <li key={`${change.path}-${index}`} className="flex min-w-0 items-center gap-2">
                <Badge>{change.status || "changed"}</Badge>
                <span className="truncate font-mono text-[11px]">{change.path || "unknown path"}</span>
              </li>
            ))}
          </ul>
        )}
      </div>
    );
  }

  if (job.type === "version-list" && Array.isArray(job.result)) {
    return (
      <div className="bg-[var(--surface)] p-3 text-xs">
        <p className="font-extrabold">{job.result.length} available versions</p>
        <p className="mt-1 font-mono text-[11px] text-[var(--muted-foreground)]">
          {job.result.slice(0, 8).map(versionValue).filter(Boolean).join(" · ") || "No semantic tags found"}
        </p>
      </div>
    );
  }

  if (job.type === "skill-discovery" && Array.isArray(job.result)) {
    return (
      <div className="bg-[var(--surface)] p-3 text-xs font-semibold">
        Found {job.result.length} skill {job.result.length === 1 ? "directory" : "directories"}
      </div>
    );
  }

  if (job.type === "update-check") {
    const updates = (job.result as { updates?: unknown[] }).updates;
    if (Array.isArray(updates)) {
      return (
        <div className="bg-[var(--surface)] p-3 text-xs font-semibold">
          {updates.length === 0
            ? "All repositories are up to date"
            : `${updates.length} ${updates.length === 1 ? "update is" : "updates are"} staged in the draft`}
        </div>
      );
    }
  }

  if (job.type === "apply" && (job.result as { applied?: unknown }).applied === true) {
    return (
      <div className="bg-[var(--surface)] p-3 text-xs font-semibold">
        The manifest was applied. {job.status === "succeeded" ? "Skills were synced." : "Sync still needs attention."}
      </div>
    );
  }

  return null;
}

function versionValue(value: unknown) {
  if (typeof value === "string") return value;
  if (!value || typeof value !== "object") return "";
  const record = value as Record<string, unknown>;
  return typeof record.version === "string"
    ? record.version
    : typeof record.Version === "string"
      ? record.Version
      : "";
}

function retryRequest(job: Job): OperationRequest | null {
  if (job.status !== "failed" || !job.request) return null;
  if (job.type === "apply") {
    const result = job.result as { applied?: unknown } | undefined;
    if (result?.applied !== true || !isApplyRequest(job.request)) return null;
    return {
      type: "sync",
      agents: job.request.agents,
      offline: job.request.offline,
      frozen: job.request.frozen,
    };
  }
  if (!isOperationRequest(job.request)) return null;
  if (job.request.type === "tidy" && job.request.confirmed !== true) return null;
  return job.request;
}

function isOperationRequest(
  request: OperationRequest | ApplyRequest,
): request is OperationRequest {
  return "type" in request && typeof request.type === "string";
}

function isApplyRequest(request: OperationRequest | ApplyRequest): request is ApplyRequest {
  return "draftRevision" in request && typeof request.draftRevision === "number";
}
