"use client";

import { useCallback, useEffect, useRef, useState } from "react";

import { api, ApiError } from "@/lib/api";
import {
  emptyManifest,
  normalizeManifest,
  type ApplyRequest,
  type Draft,
  type Job,
  type Manifest,
  type OperationRequest,
  type Scope,
  type Workspace,
} from "@/lib/models";

type Drafts = Partial<Record<Scope, Draft | null>>;

type RunSettings = {
  offline?: boolean;
  frozen?: boolean;
  agents?: string[];
};

type EditorDirtyScopes = Record<Scope, boolean>;

function errorMessage(error: unknown) {
  if (error instanceof ApiError) {
    if (error.status === 409) {
      return "The manifest or shared draft changed since you reviewed it. Your edits are still safe; review the latest state before saving, applying, or discarding.";
    }
    return error.message;
  }
  return error instanceof Error ? error.message : "Something went wrong";
}

export function useSkillmod() {
  const [workspace, setWorkspace] = useState<Workspace | null>(null);
  const [drafts, setDrafts] = useState<Drafts>({});
  const [jobs, setJobs] = useState<Job[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [runSettings, setRunSettings] = useState<RunSettings>({});
  const [editorDirtyScopes, setEditorDirtyScopes] = useState<EditorDirtyScopes>({
    repo: false,
    local: false,
    user: false,
  });
  const [scopePending, setScopePending] = useState<Record<Scope, number>>({
    repo: 0,
    local: 0,
    user: 0,
  });
  const [applyingScopes, setApplyingScopes] = useState<Set<Scope>>(new Set());
  const mounted = useRef(true);
  const jobStatuses = useRef(new Map<string, Job["status"]>());
  const jobsInitialized = useRef(false);
  const quietlyAwaitedJobs = useRef(new Set<string>());
  const scopeQueues = useRef<Partial<Record<Scope, Promise<unknown>>>>({});
  const applyingScopesRef = useRef(new Set<Scope>());
  const editorDirtyScopesRef = useRef<EditorDirtyScopes>({
    repo: false,
    local: false,
    user: false,
  });

  const mergeJob = useCallback((job: Job) => {
    if (!mounted.current) return;
    setJobs((current) => {
      const existing = current.find((item) => item.id === job.id);
      const merged = existing
        ? {
            ...existing,
            ...job,
            request: job.request ?? existing.request,
            result: job.result ?? existing.result,
            logs: job.logs ?? existing.logs,
          }
        : job;
      return [merged, ...current.filter((item) => item.id !== job.id)];
    });
  }, []);

  const refreshJobs = useCallback(async (signal?: AbortSignal) => {
    try {
      const next = await api.jobs(signal);
      if (mounted.current) {
        if (!jobsInitialized.current) {
          jobStatuses.current = new Map(next.map((job) => [job.id, job.status]));
          jobsInitialized.current = true;
        }
        setJobs((current) =>
          next.map((summary) => {
            const existing = current.find((job) => job.id === summary.id);
            return existing
              ? {
                  ...existing,
                  ...summary,
                  request: summary.request ?? existing.request,
                  result: summary.result ?? existing.result,
                  logs: summary.logs ?? existing.logs,
                }
              : summary;
          }),
        );
      }
    } catch (reason) {
      if (!(reason instanceof DOMException && reason.name === "AbortError")) {
        if (mounted.current) setError(errorMessage(reason));
      }
    }
  }, []);

  const refreshWorkspace = useCallback(async (signal?: AbortSignal) => {
    try {
      const next = await api.workspace(signal);
      if (mounted.current) setWorkspace(next);
    } catch (reason) {
      if (!(reason instanceof DOMException && reason.name === "AbortError")) {
        if (mounted.current) setError(errorMessage(reason));
      }
    }
  }, []);

  const refreshDrafts = useCallback(async (signal?: AbortSignal) => {
    try {
      const scopes: Scope[] = ["repo", "local", "user"];
      const results = await Promise.all(
        scopes.map(async (scope) => [scope, await api.draft(scope, signal)] as const),
      );
      if (mounted.current) setDrafts(Object.fromEntries(results) as Drafts);
    } catch (reason) {
      if (!(reason instanceof DOMException && reason.name === "AbortError")) {
        if (mounted.current) setError(errorMessage(reason));
      }
    }
  }, []);

  const refresh = useCallback(async () => {
    setError(null);
    await Promise.all([refreshWorkspace(), refreshDrafts(), refreshJobs()]);
  }, [refreshDrafts, refreshJobs, refreshWorkspace]);

  useEffect(() => {
    mounted.current = true;
    const controller = new AbortController();
    void Promise.all([
      refreshWorkspace(controller.signal),
      refreshDrafts(controller.signal),
      refreshJobs(controller.signal),
    ]).finally(() => {
      if (mounted.current) setLoading(false);
    });
    return () => {
      mounted.current = false;
      controller.abort();
    };
  }, [refreshDrafts, refreshJobs, refreshWorkspace]);

  useEffect(() => {
    const active = jobs.some((job) => job.status === "queued" || job.status === "running");
    const delay = document.hidden ? 15_000 : active ? 1_000 : 5_000;
    const id = window.setInterval(() => void refreshJobs(), delay);
    return () => window.clearInterval(id);
  }, [jobs, refreshJobs]);

  useEffect(() => {
    if (!notice) return;
    const id = window.setTimeout(() => setNotice(null), 5_000);
    return () => window.clearTimeout(id);
  }, [notice]);

  useEffect(() => {
    const completed: Job[] = [];
    const nextStatuses = new Map<string, Job["status"]>();
    for (const job of jobs) {
      nextStatuses.set(job.id, job.status);
      const previous = jobStatuses.current.get(job.id);
      if (
        jobsInitialized.current &&
        previous !== job.status &&
        (job.status === "succeeded" || job.status === "failed" || job.status === "cancelled")
      ) {
        completed.push(job);
      }
    }
    jobStatuses.current = nextStatuses;
    if (!jobsInitialized.current) return;
    if (completed.length > 0) {
      // Apply and update-check jobs mutate layer/draft state. Refreshing all
      // local snapshots also keeps health current after sync and verify jobs.
      void Promise.all([refreshWorkspace(), refreshDrafts()]);
      for (const job of completed) {
        if (job.type === "apply" && job.scope) {
          applyingScopesRef.current.delete(job.scope);
          setApplyingScopes(new Set(applyingScopesRef.current));
        }
        void api.job(job.id).then((detail) => {
          mergeJob(detail);
          if (!mounted.current) return;
          if (quietlyAwaitedJobs.current.has(job.id)) return;
          if (detail.status === "failed") {
            const applied = (detail.result as { applied?: unknown } | undefined)?.applied === true;
            setError(
              applied
                ? `Manifest applied, but sync failed. Retry sync from Operations; expand the failed job for technical details.`
                : `${jobLabel(detail.type)} failed. ${friendlyJobError(detail)}`,
            );
          } else if (detail.status === "cancelled") {
            const applied = (detail.result as { applied?: unknown } | undefined)?.applied === true;
            if (detail.type === "apply" && applied) {
              setError(
                "Manifest applied, but sync was cancelled. Run Sync from Operations to finish updating skill links.",
              );
            } else {
              setNotice(`${jobLabel(detail.type)} cancelled`);
            }
          } else {
            setNotice(successMessage(detail));
          }
        }).catch((reason) => {
          if (mounted.current) setError(errorMessage(reason));
        });
      }
    }
  }, [jobs, mergeJob, refreshDrafts, refreshWorkspace]);

  const enqueueScope = useCallback(
    <T,>(scope: Scope, action: () => Promise<T>): Promise<T> => {
      setScopePending((current) => ({ ...current, [scope]: current[scope] + 1 }));
      const previous = scopeQueues.current[scope] ?? Promise.resolve();
      const next = previous.catch(() => undefined).then(action);
      scopeQueues.current[scope] = next.then(
        () => undefined,
        () => undefined,
      );
      return next.finally(() => {
        if (mounted.current) {
          setScopePending((current) => ({
            ...current,
            [scope]: Math.max(0, current[scope] - 1),
          }));
        }
      });
    },
    [],
  );

  const setEditorDirty = useCallback((scope: Scope, dirty: boolean) => {
    if (editorDirtyScopesRef.current[scope] === dirty) return;
    editorDirtyScopesRef.current = { ...editorDirtyScopesRef.current, [scope]: dirty };
    setEditorDirtyScopes(editorDirtyScopesRef.current);
  }, []);

  const updateDraft = useCallback(
    async (
      scope: Scope,
      update: Manifest | ((manifest: Manifest) => Manifest),
    ) => {
      if (!workspace) return null;
      const replacesWholeManifest = typeof update !== "function";
      if (!replacesWholeManifest && editorDirtyScopesRef.current[scope]) {
        setError(
          `Save or discard the unsaved ${scopeLabel(scope).toLowerCase()} manifest text before changing this draft elsewhere.`,
        );
        return null;
      }
      // A full-manifest editor save represents exactly what the user reviewed.
      // Capture that revision before entering the mutation queue so another tab
      // cannot advance the shared draft and have this save silently overwrite it.
      const reviewedDraft = replacesWholeManifest ? drafts[scope] ?? null : null;
      return enqueueScope(scope, async () => {
        if (applyingScopesRef.current.has(scope)) {
          setError(`Wait for the ${scope} draft apply to finish before editing it.`);
          return null;
        }
        setBusy(`draft:${scope}`);
        setError(null);
        try {
          // Small structured edits compose with the latest shared draft. A
          // complete JSON editor save must instead use the revision that was
          // visible when Save was pressed and let the API reject stale text.
          const remoteDraft = replacesWholeManifest ? reviewedDraft : await api.draft(scope);
          const layer = workspace.layers[scope];
          const base = normalizeManifest(
            remoteDraft?.manifest ??
              layer?.manifest ??
              emptyManifest(scope === "repo" ? workspace.module : undefined),
            scope,
            workspace.module,
          );
          const manifest = normalizeManifest(
            typeof update === "function" ? update(base) : update,
            scope,
            workspace.module,
          );
          const saved = await api.saveDraft(scope, {
            draftRevision: replacesWholeManifest
              ? reviewedDraft?.revision ?? 0
              : remoteDraft?.revision,
            sourceRevision: remoteDraft?.sourceRevision ?? layer?.revision ?? "",
            manifest,
          });
          if (mounted.current) {
            setDrafts((current) => ({ ...current, [scope]: saved }));
            if (replacesWholeManifest) setEditorDirty(scope, false);
            setNotice(`${scopeLabel(scope)} draft saved`);
          }
          return saved;
        } catch (reason) {
          if (reason instanceof ApiError && reason.status === 409) {
            // Keep the conflicting draft intact, but refresh the on-disk layer
            // revision so an explicit discard-and-recreate starts from the
            // latest manifest instead of immediately conflicting again.
            void refreshWorkspace();
          }
          if (mounted.current) setError(errorMessage(reason));
          return null;
        } finally {
          if (mounted.current) setBusy(null);
        }
      });
    },
    [drafts, enqueueScope, refreshWorkspace, setEditorDirty, workspace],
  );

  const discardDraft = useCallback(async (scope: Scope) => {
    const reviewedDraft = drafts[scope];
    if (!reviewedDraft) {
      setError(`There is no ${scopeLabel(scope).toLowerCase()} draft to discard.`);
      return false;
    }
    return enqueueScope(scope, async () => {
      if (applyingScopesRef.current.has(scope)) {
        setError(`Wait for the ${scope} draft apply to finish before discarding it.`);
        return false;
      }
      setBusy(`draft:${scope}`);
      setError(null);
      try {
        await api.deleteDraft(scope, reviewedDraft.revision);
        if (mounted.current) {
          setDrafts((current) => ({ ...current, [scope]: null }));
          setEditorDirty(scope, false);
          setNotice(`${scopeLabel(scope)} draft discarded`);
        }
        return true;
      } catch (reason) {
        if (mounted.current) setError(errorMessage(reason));
        return false;
      } finally {
        if (mounted.current) setBusy(null);
      }
    });
  }, [drafts, enqueueScope, setEditorDirty]);

  const applyDraft = useCallback(
    async (scope: Scope, options: Omit<ApplyRequest, "draftRevision" | "sourceRevision">) => {
      if (editorDirtyScopesRef.current[scope]) {
        setError(
          `Save the unsaved ${scopeLabel(scope).toLowerCase()} manifest text before applying this draft.`,
        );
        return null;
      }
      // Apply the revision the user can see. Fetching the newest shared draft
      // here would make Apply act on edits this browser has never reviewed.
      const reviewedDraft = drafts[scope];
      if (!reviewedDraft) {
        setError(`There is no ${scopeLabel(scope).toLowerCase()} draft to apply.`);
        return null;
      }
      return enqueueScope(scope, async () => {
        if (editorDirtyScopesRef.current[scope]) {
          setError(
            `Save the unsaved ${scopeLabel(scope).toLowerCase()} manifest text before applying this draft.`,
          );
          return null;
        }
        if (applyingScopesRef.current.has(scope)) return null;
        applyingScopesRef.current.add(scope);
        setApplyingScopes(new Set(applyingScopesRef.current));
        setBusy(`apply:${scope}`);
        setError(null);
        try {
          const response = await api.applyDraft(scope, {
            ...runSettings,
            ...options,
            draftRevision: reviewedDraft.revision,
            sourceRevision: reviewedDraft.sourceRevision,
          });
          if (mounted.current) {
            setDrafts((current) => ({ ...current, [scope]: reviewedDraft }));
            mergeJob(response.job);
            setNotice("Apply and sync queued");
          }
          return response.job;
        } catch (reason) {
          applyingScopesRef.current.delete(scope);
          if (reason instanceof ApiError && reason.status === 409) {
            void refreshWorkspace();
          }
          if (mounted.current) {
            setApplyingScopes(new Set(applyingScopesRef.current));
            setError(errorMessage(reason));
          }
          return null;
        } finally {
          if (mounted.current) setBusy(null);
        }
      });
    },
    [drafts, enqueueScope, mergeJob, refreshWorkspace, runSettings],
  );

  const runOperation = useCallback(async (operation: OperationRequest) => {
    if (operation.type === "update-check") {
      const dirtyScope = operation.scope
        ? editorDirtyScopesRef.current[operation.scope]
          ? operation.scope
          : null
        : (["repo", "local", "user"] as const).find(
            (scope) => editorDirtyScopesRef.current[scope],
          ) ?? null;
      if (dirtyScope) {
        setError(
          `Save the unsaved ${scopeLabel(dirtyScope).toLowerCase()} manifest text before checking for updates.`,
        );
        return null;
      }
    }
    const request = operationWithRunSettings(operation, runSettings);
    setBusy(`operation:${request.type}`);
    setError(null);
    try {
      const response = await api.runOperation(request);
      if (mounted.current) {
        mergeJob(response.job);
        setNotice(`${request.type.replaceAll("-", " ")} queued`);
      }
      return response.job;
    } catch (reason) {
      if (mounted.current) setError(errorMessage(reason));
      return null;
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [mergeJob, runSettings]);

  const waitForJob = useCallback(async (id: string) => {
    quietlyAwaitedJobs.current.add(id);
    for (let attempt = 0; attempt < 750; attempt += 1) {
      try {
        const job = await api.job(id);
        mergeJob(job);
        if (job.status === "succeeded") return job;
        if (job.status === "failed" || job.status === "cancelled") {
          if (mounted.current) {
            const applied =
              job.type === "apply" &&
              (job.result as { applied?: unknown } | undefined)?.applied === true;
            setError(
              job.status === "cancelled" && applied
                ? "Manifest applied, but sync was cancelled. Run Sync from Operations to finish updating skill links."
                : job.status === "cancelled"
                  ? `${jobLabel(job.type)} cancelled`
                : `${jobLabel(job.type)} failed. ${friendlyJobError(job)}`,
            );
          }
          return null;
        }
        await new Promise((resolve) => window.setTimeout(resolve, 400));
      } catch (reason) {
        if (mounted.current) setError(errorMessage(reason));
        return null;
      }
    }
    if (mounted.current) setError("The operation did not finish within five minutes");
    return null;
  }, [mergeJob]);

  const loadJob = useCallback(async (id: string) => {
    try {
      const job = await api.job(id);
      mergeJob(job);
      return job;
    } catch (reason) {
      if (mounted.current) setError(errorMessage(reason));
      return null;
    }
  }, [mergeJob]);

  const runOperationAndWait = useCallback(
    async (operation: OperationRequest) => {
      const queued = await runOperation(operation);
      return queued ? waitForJob(queued.id) : null;
    },
    [runOperation, waitForJob],
  );

  const cancelJob = useCallback(async (id: string) => {
    try {
      const job = await api.cancelJob(id);
      if (job) mergeJob(job);
      await refreshJobs();
      if (mounted.current) {
        setNotice(job && job.status === "cancelled" ? "Job cancelled" : "Cancellation requested");
      }
    } catch (reason) {
      if (mounted.current) setError(errorMessage(reason));
    }
  }, [mergeJob, refreshJobs]);

  const updateRunSettings = useCallback((update: Partial<RunSettings>) => {
    setRunSettings((current) => ({ ...current, ...update }));
  }, []);

  const isScopeBusy = useCallback(
    (scope: Scope) =>
      scopePending[scope] > 0 ||
      applyingScopes.has(scope) ||
      jobs.some(
        (job) =>
          (job.type === "apply" || job.type === "update-check") &&
          job.scope === scope &&
          (job.status === "queued" || job.status === "running"),
      ),
    [applyingScopes, jobs, scopePending],
  );

  return {
    workspace,
    drafts,
    jobs,
    loading,
    busy,
    error,
    notice,
    refresh,
    refreshJobs,
    updateDraft,
    discardDraft,
    applyDraft,
    runOperation,
    runOperationAndWait,
    loadJob,
    cancelJob,
    runSettings,
    editorDirtyScopes,
    setEditorDirty,
    updateRunSettings,
    isScopeBusy,
    dismissError: () => setError(null),
    dismissNotice: () => setNotice(null),
  };
}

function jobLabel(type: Job["type"]) {
  return type === "apply"
    ? "Apply and sync"
    : type.replaceAll("-", " ").replace(/^./, (character) => character.toUpperCase());
}

function successMessage(job: Job) {
  if (job.type === "apply") return "Draft applied and skills synced";
  if (job.type === "update-check") {
    const count = Array.isArray((job.result as { updates?: unknown } | undefined)?.updates)
      ? ((job.result as { updates: unknown[] }).updates.length)
      : undefined;
    return count === undefined
      ? "Update check completed"
      : count === 0
        ? "Everything is up to date"
        : `${count} ${count === 1 ? "update is" : "updates are"} ready in the draft`;
  }
  return `${jobLabel(job.type)} completed`;
}

function friendlyJobError(job: Job) {
  const message = job.error?.message ?? "Expand the job for technical details.";
  const normalized = message.toLowerCase();
  if (normalized.includes("not managed by skillmod")) {
    return "A target path is already occupied. Remove or rename it, then retry.";
  }
  if (normalized.includes("authentication") || normalized.includes("permission denied")) {
    return "Git authentication failed. Check your credentials, SSH agent, or repository access.";
  }
  if (normalized.includes("offline")) {
    return "The required snapshot is not cached for offline use.";
  }
  if (normalized.includes("checksum")) {
    return "Snapshot verification failed. Review the job before changing any checksum.";
  }
  if (normalized.includes("revision") && normalized.includes("match")) {
    return "The manifest or draft changed. Review the preserved draft before trying again.";
  }
  return "Expand the failed job for technical details.";
}

function operationWithRunSettings(
  operation: OperationRequest,
  settings: RunSettings,
): OperationRequest {
  const request = { ...operation };

  // Only send settings that have meaning for the selected workflow. Keeping
  // the transport precise makes retained retry requests easier to understand
  // and avoids implying, for example, that Frozen changes a version listing.
  switch (operation.type) {
    case "resolve":
    case "version-list":
    case "skill-discovery":
    case "update-check":
    case "diff":
      request.offline = operation.offline ?? settings.offline;
      delete request.frozen;
      delete request.agents;
      break;
    case "sync":
      request.offline = operation.offline ?? settings.offline;
      request.frozen = operation.frozen ?? settings.frozen;
      request.agents = operation.agents ?? settings.agents;
      break;
    case "download":
      request.offline = operation.offline ?? settings.offline;
      request.frozen = operation.frozen ?? settings.frozen;
      delete request.agents;
      break;
    case "verify":
      request.agents = operation.agents ?? settings.agents;
      delete request.offline;
      delete request.frozen;
      break;
    case "tidy":
      delete request.offline;
      delete request.frozen;
      delete request.agents;
      break;
  }
  return request;
}

function scopeLabel(scope: Scope) {
  if (scope === "repo") return "Repository";
  if (scope === "local") return "Local";
  return "User";
}

export type SkillmodController = ReturnType<typeof useSkillmod>;
