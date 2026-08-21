"use client";

import { Tabs } from "@base-ui/react/tabs";
import {
  Activity,
  ArrowRight,
  Blocks,
  GitFork,
  Layers3,
  LayoutDashboard,
  RefreshCw,
  Sparkles,
  X,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import { OperationsPanel } from "@/components/panels/operations";
import { OverviewPanel } from "@/components/panels/overview";
import { OverridesPanel } from "@/components/panels/overrides";
import { RepositoriesPanel } from "@/components/panels/repositories";
import { SkillsPanel } from "@/components/panels/skills";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useSkillmod } from "@/hooks/use-skillmod";
import type { Job, Scope } from "@/lib/models";
import { shortPath } from "@/lib/utils";

const navItems = [
  { value: "overview", label: "Overview", icon: LayoutDashboard },
  { value: "repositories", label: "Repositories", icon: GitFork },
  { value: "skills", label: "Skills", icon: Sparkles },
  { value: "overrides", label: "Overrides", icon: Layers3 },
  { value: "operations", label: "Operations", icon: Activity },
] as const;

type TabValue = (typeof navItems)[number]["value"];

const TAB_SESSION_KEY = "skillmod.active-tab";

function isTabValue(value: unknown): value is TabValue {
  return typeof value === "string" && navItems.some((item) => item.value === value);
}

function sessionTab(): TabValue | null {
  try {
    const value = window.sessionStorage.getItem(TAB_SESSION_KEY);
    return isTabValue(value) ? value : null;
  } catch {
    return null;
  }
}

export function Dashboard() {
  const controller = useSkillmod();
  const { workspace, drafts, jobs, loading, error, notice, refresh, dismissError, dismissNotice } =
    controller;
  const [activeTab, setActiveTab] = useState<TabValue>("overview");

  const selectTab = useCallback((nextTab: TabValue) => {
    setActiveTab(nextTab);
    try {
      window.sessionStorage.setItem(TAB_SESSION_KEY, nextTab);
    } catch {
      // Session storage can be unavailable in privacy-restricted browser contexts.
    }
    const url = new URL(window.location.href);
    url.hash = nextTab;
    window.history.replaceState(window.history.state, "", url);
    if (window.scrollY > 0) window.scrollTo({ top: 0 });
  }, []);

  const navigateTo = useCallback(
    (nextTab: TabValue, focusId?: string) => {
      selectTab(nextTab);
      if (focusId) {
        window.setTimeout(() => document.getElementById(focusId)?.focus(), 0);
      }
    },
    [selectTab],
  );

  useEffect(() => {
    const syncFromLocation = (includeSession: boolean) => {
      const hashTab = window.location.hash.slice(1);
      if (isTabValue(hashTab)) {
        setActiveTab(hashTab);
        return;
      }
      if (includeSession) {
        const storedTab = sessionTab();
        if (storedTab) setActiveTab(storedTab);
      }
    };

    syncFromLocation(true);
    const onHashChange = () => syncFromLocation(false);
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  if (loading) return <LoadingDashboard />;

  if (!workspace) {
    return (
      <main className="grid min-h-screen place-items-center p-6">
        <div className="max-w-md rounded-3xl border border-[var(--border)] bg-[var(--surface)] p-8 text-center shadow-xl shadow-slate-900/5">
          <span className="mx-auto grid size-12 place-items-center rounded-2xl bg-[var(--danger-soft)] text-[var(--danger)]">
            <Blocks className="size-6" />
          </span>
          <h1 className="mt-5 text-xl font-black">Workspace unavailable</h1>
          <p className="mt-2 text-sm leading-6 text-[var(--muted-foreground)]">
            {error || "The local skillmod API did not return workspace information."}
          </p>
          <Button className="mt-5" onClick={() => void refresh()}>
            <RefreshCw className="size-4" /> Retry
          </Button>
        </div>
      </main>
    );
  }

  return (
    <Tabs.Root
      value={activeTab}
      onValueChange={(value) => {
        if (isTabValue(value)) selectTab(value);
      }}
      className="min-h-screen w-full min-w-0 overflow-x-clip"
    >
      <a
        href="#workspace-content"
        onClick={(event) => {
          event.preventDefault();
          document.getElementById("workspace-content")?.focus();
        }}
        className="fixed left-3 top-3 z-50 -translate-y-20 rounded-lg bg-[var(--foreground)] px-4 py-2 text-sm font-bold text-[var(--background)] shadow-lg transition focus:translate-y-0 focus:outline-none focus:ring-2 focus:ring-[var(--ring)] focus:ring-offset-2"
      >
        Skip to workspace content
      </a>
      <header className="sticky top-0 z-30 border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--background)_92%,transparent)] backdrop-blur-xl">
        <div className="mx-auto flex h-16 max-w-[1500px] items-center gap-3 px-4 sm:px-6">
          <div className="flex min-w-0 items-center gap-3">
            <span className="grid size-9 shrink-0 place-items-center rounded-xl bg-[var(--foreground)] text-[var(--background)] shadow-sm">
              <Blocks className="size-4" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <span className="text-sm font-black tracking-[-0.025em]">skillmod</span>
                <Badge tone={syncTone(workspace.health?.synced)} className="hidden sm:inline-flex">
                  {syncLabel(workspace.health?.synced)}
                </Badge>
              </div>
              <p className="max-w-[46vw] truncate font-mono text-[10px] text-[var(--faint-foreground)] sm:max-w-md">
                {shortPath(workspace.root)}
              </p>
            </div>
          </div>
          <div className="ml-auto flex items-center gap-2">
            <span className="hidden text-right lg:block">
              <span className="block text-[10px] font-bold uppercase tracking-wider text-[var(--faint-foreground)]">
                Module
              </span>
              <span className="block max-w-72 truncate font-mono text-xs font-bold">
                {workspace.module || workspace.effective.module || "unassigned"}
              </span>
            </span>
            <Button
              size="icon"
              variant="secondary"
              aria-label="Refresh workspace"
              onClick={() => void refresh()}
            >
              <RefreshCw className="size-4" />
            </Button>
          </div>
        </div>
      </header>

      {(error || notice) && (
        <div
          aria-live="polite"
          className="pointer-events-none fixed inset-x-4 bottom-4 z-40 ml-auto flex max-w-lg flex-col gap-2 sm:right-6 sm:left-auto sm:bottom-6 sm:w-[min(28rem,calc(100vw-3rem))]"
        >
          {error && (
            <Notice tone="danger" onClose={dismissError}>
              {error}
            </Notice>
          )}
          {notice && (
            <Notice tone="good" onClose={dismissNotice}>
              {notice}
            </Notice>
          )}
        </div>
      )}

      <div className="mx-auto grid w-full min-w-0 max-w-[1500px] lg:grid-cols-[220px_minmax(0,1fr)]">
        <aside className="relative min-w-0 max-w-full overflow-hidden border-b border-[var(--border)] bg-[var(--surface)] lg:min-h-[calc(100vh-4rem)] lg:overflow-visible lg:border-b-0 lg:border-r">
          <Tabs.List
            aria-label="Skillmod sections"
            className="scrollbar-none flex w-full min-w-0 max-w-full gap-1 overflow-x-auto p-2 sm:px-4 lg:sticky lg:top-20 lg:flex-col lg:overflow-visible lg:p-4"
          >
            {navItems.map((item) => {
              const Icon = item.icon;
              return (
                <Tabs.Tab
                  key={item.value}
                  value={item.value}
                  className="group flex h-11 shrink-0 items-center gap-2.5 rounded-lg px-3 text-sm font-bold text-[var(--muted-foreground)] outline-none transition hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] data-[active]:bg-[var(--foreground)] data-[active]:text-[var(--background)] focus-visible:ring-2 focus-visible:ring-[var(--ring)] lg:h-10 lg:w-full"
                >
                  <Icon className="size-4" />
                  {item.label}
                </Tabs.Tab>
              );
            })}
          </Tabs.List>
          <span
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 right-0 w-8 bg-gradient-to-l from-[var(--surface)] to-transparent lg:hidden"
          />
          <div className="m-4 mt-auto hidden rounded-xl border border-[var(--accent-border)] bg-[var(--accent-soft)] p-3 lg:block">
            <div className="flex items-center gap-2 text-xs font-extrabold">
              <span className="grid size-6 place-items-center rounded-md bg-[var(--accent)] text-[var(--accent-foreground)]">
                <Sparkles className="size-3" />
              </span>
              Git-native
            </div>
            <p className="mt-2 text-[11px] leading-5 text-[var(--muted-foreground)]">
              Exact tags, immutable commits, and consumer-owned layouts.
            </p>
          </div>
        </aside>

        <main
          id="workspace-content"
          tabIndex={-1}
          className="min-w-0 px-4 py-6 outline-none sm:px-6 sm:py-8 xl:px-9"
        >
          <WorkspaceStatus
            drafts={drafts}
            jobs={jobs}
            onReview={() => navigateTo("overrides", "overrides-title")}
            onApply={() => navigateTo("operations", "ready-to-apply")}
            onViewJobs={() => navigateTo("operations", "job-history-title")}
          />
          <Tabs.Panel value="overview" keepMounted>
            <OverviewPanel
              controller={controller}
              onAddRepository={() => navigateTo("repositories", "repo-path")}
            />
          </Tabs.Panel>
          <Tabs.Panel value="repositories" keepMounted>
            <RepositoriesPanel controller={controller} />
          </Tabs.Panel>
          <Tabs.Panel value="skills" keepMounted>
            <SkillsPanel controller={controller} />
          </Tabs.Panel>
          <Tabs.Panel value="overrides" keepMounted>
            <OverridesPanel controller={controller} />
          </Tabs.Panel>
          <Tabs.Panel value="operations" keepMounted>
            <OperationsPanel controller={controller} />
          </Tabs.Panel>
        </main>
      </div>
    </Tabs.Root>
  );
}

function WorkspaceStatus({
  drafts,
  jobs,
  onReview,
  onApply,
  onViewJobs,
}: {
  drafts: Partial<Record<Scope, { revision: number } | null>>;
  jobs: Job[];
  onReview: () => void;
  onApply: () => void;
  onViewJobs: () => void;
}) {
  const draftEntries = (["repo", "local", "user"] as const).flatMap((scope) => {
    const draft = drafts[scope];
    return draft ? [{ scope, revision: draft.revision }] : [];
  });
  const activeJobs = jobs.filter((job) => job.status === "queued" || job.status === "running");

  if (draftEntries.length === 0 && activeJobs.length === 0) return null;

  return (
    <section
      aria-label="Workspace status"
      className="mb-5 flex flex-col gap-3 rounded-2xl border border-[var(--accent-border)] bg-[var(--accent-soft)] p-4 sm:flex-row sm:items-center"
    >
      <div className="min-w-0 flex-1">
        {draftEntries.length > 0 && (
          <p className="text-sm font-extrabold">
            {draftEntries.length} unapplied {draftEntries.length === 1 ? "draft" : "drafts"}
            <span className="ml-2 font-mono text-[11px] font-semibold text-[var(--muted-foreground)]">
              {draftEntries.map((draft) => `${draft.scope} r${draft.revision}`).join(" · ")}
            </span>
          </p>
        )}
        {activeJobs.length > 0 && (
          <p className="mt-1 text-xs font-semibold text-[var(--muted-foreground)]">
            {activeJobs.length} {activeJobs.length === 1 ? "job is" : "jobs are"} queued or running.
          </p>
        )}
        {draftEntries.length > 0 && (
          <p className="mt-1 text-xs text-[var(--muted-foreground)]">
            Review the staged layers, then choose sync settings before applying them.
          </p>
        )}
      </div>
      <div className="flex shrink-0 flex-wrap gap-2">
        {draftEntries.length > 0 ? (
          <>
            <Button size="sm" variant="secondary" className="h-11 sm:h-8" onClick={onReview}>
              Review drafts
            </Button>
            <Button size="sm" variant="accent" className="h-11 sm:h-8" onClick={onApply}>
              Review & apply <ArrowRight className="size-3.5" />
            </Button>
            {activeJobs.length > 0 && (
              <Button size="sm" variant="secondary" className="h-11 sm:h-8" onClick={onViewJobs}>
                View jobs
              </Button>
            )}
          </>
        ) : (
          <Button size="sm" variant="secondary" className="h-11 sm:h-8" onClick={onViewJobs}>
            View jobs <ArrowRight className="size-3.5" />
          </Button>
        )}
      </div>
    </section>
  );
}

function syncTone(synced?: boolean): "good" | "warn" | "neutral" {
  if (synced === true) return "good";
  if (synced === false) return "warn";
  return "neutral";
}

function syncLabel(synced?: boolean) {
  if (synced === true) return "synced";
  if (synced === false) return "unsynced";
  return "sync unknown";
}

function Notice({
  tone,
  children,
  onClose,
}: {
  tone: "good" | "danger";
  children: string;
  onClose: () => void;
}) {
  return (
    <div
      role={tone === "danger" ? "alert" : "status"}
      className={`pointer-events-auto flex items-start gap-3 rounded-xl border px-4 py-3 text-sm shadow-lg ${
        tone === "danger"
          ? "border-red-200 bg-[var(--danger-soft)] text-[var(--danger)]"
          : "border-emerald-200 bg-[var(--good-soft)] text-[var(--good)]"
      }`}
    >
      <span className="min-w-0 flex-1 font-semibold">{children}</span>
      <button
        type="button"
        aria-label="Dismiss"
        onClick={onClose}
        className="-m-2 grid size-11 shrink-0 place-items-center rounded-lg hover:bg-black/5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-current"
      >
        <X className="size-4" />
      </button>
    </div>
  );
}

function LoadingDashboard() {
  return (
    <main aria-busy="true" aria-label="Loading workspace" className="min-h-screen animate-pulse">
      <p role="status" className="sr-only">
        Loading workspace
      </p>
      <div className="h-16 border-b border-[var(--border)] bg-[var(--surface)]" />
      <div className="mx-auto grid w-full min-w-0 max-w-[1500px] lg:grid-cols-[220px_minmax(0,1fr)]">
        <div className="hidden min-h-[calc(100vh-4rem)] border-r border-[var(--border)] bg-[var(--surface)] p-4 lg:block">
          {[0, 1, 2, 3, 4].map((item) => (
            <div key={item} className="mb-2 h-10 rounded-lg bg-[var(--surface-hover)]" />
          ))}
        </div>
        <div className="p-6 sm:p-9">
          <div className="h-3 w-28 rounded bg-[var(--surface-hover)]" />
          <div className="mt-3 h-9 w-80 max-w-full rounded bg-[var(--surface-hover)]" />
          <div className="mt-8 grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            {[0, 1, 2, 3].map((item) => (
              <div key={item} className="h-32 rounded-2xl bg-[var(--surface)]" />
            ))}
          </div>
        </div>
      </div>
    </main>
  );
}
