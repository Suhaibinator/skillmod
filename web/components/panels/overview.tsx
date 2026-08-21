import {
  Activity,
  ArrowRight,
  Bot,
  Boxes,
  CheckCircle2,
  GitBranch,
  Link2,
} from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import type { SkillmodController } from "@/hooks/use-skillmod";
import { formatTime, shortPath } from "@/lib/utils";
import { EmptyState, PanelHeading } from "@/components/panels/shared";

const metricIcons = [GitBranch, Boxes, Link2, Bot];

export function OverviewPanel({
  controller,
  onAddRepository,
}: {
  controller: SkillmodController;
  onAddRepository?: () => void;
}) {
  const { workspace, jobs } = controller;
  if (!workspace) return null;

  const manifest = workspace.effective;
  const skills = workspace.skills ?? manifest.maps.map((mapping) => ({
    alias: mapping.alias,
    repo: mapping.repo,
    dir: mapping.dir,
    linked: false,
    enabled: true,
  }));
  const agents = workspace.agents ?? [];
  const metrics = [
    ["Repositories", manifest.repos.length, "versioned sources"],
    ["Mapped skills", manifest.maps.length, "ready to project"],
    ["Active links", skills.filter((skill) => skill.linked === true).length, "confirmed across agents"],
    ["Agents", agents.filter((agent) => agent.detected === true).length, "detected locally"],
  ] as const;
  const recentJobs = jobs.slice(0, 5);

  return (
    <section aria-labelledby="overview-title">
      <PanelHeading
        id="overview-title"
        eyebrow="Workspace pulse"
        title="Everything in one place"
        description="See what is pinned, projected, and ready before changing a manifest or touching a link."
        action={
          manifest.repos.length === 0 && onAddRepository ? (
            <Button variant="accent" onClick={onAddRepository}>
              Add a repository <ArrowRight className="size-4" />
            </Button>
          ) : undefined
        }
      />

      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {metrics.map(([label, value, detail], index) => {
          const Icon = metricIcons[index];
          return (
            <Card key={label} className="overflow-hidden">
              <CardContent className="relative p-5">
                <Icon className="absolute right-4 top-4 size-5 text-[var(--faint-foreground)]" />
                <p className="text-xs font-bold text-[var(--muted-foreground)]">{label}</p>
                <p className="mt-3 text-3xl font-black tracking-[-0.05em]">{value}</p>
                <p className="mt-1 text-xs text-[var(--faint-foreground)]">{detail}</p>
              </CardContent>
            </Card>
          );
        })}
      </div>

      <div className="mt-4 grid gap-4 xl:grid-cols-[1.1fr_.9fr]">
        <Card>
          <CardHeader className="flex-row items-center justify-between">
            <div>
              <h2 className="text-sm font-extrabold">Workspace health</h2>
              <p className="mt-1 text-xs text-[var(--muted-foreground)]">
                Read-only checks from the current local state
              </p>
            </div>
            <Badge tone={healthTone(workspace.health?.synced)}>
              <span className="size-1.5 rounded-full bg-current" />
              {syncStatusLabel(workspace.health?.synced)}
            </Badge>
          </CardHeader>
          <CardContent className="space-y-2">
            <HealthRow
              icon={CheckCircle2}
              label="Snapshot cache"
              value={healthMessage(workspace.health?.cache, "Snapshot check passed")}
              status={healthStatus(workspace.health?.cache?.ok)}
            />
            <HealthRow
              icon={Link2}
              label="Skill links"
              value={healthMessage(workspace.health?.links, "Link check passed")}
              status={healthStatus(workspace.health?.links?.ok)}
            />
            <HealthRow
              icon={GitBranch}
              label="Workspace"
              value={shortPath(workspace.root)}
              status="healthy"
            />
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <div className="flex items-center gap-2">
              <Activity className="size-4 text-[var(--accent-strong)]" />
              <h2 className="text-sm font-extrabold">Recent activity</h2>
            </div>
          </CardHeader>
          <CardContent>
            {recentJobs.length === 0 ? (
              <EmptyState>Operations will appear here as you run them.</EmptyState>
            ) : (
              <ol className="space-y-1">
                {recentJobs.map((job) => (
                  <li
                    key={job.id}
                    className="flex items-center justify-between gap-3 rounded-xl px-3 py-2.5 hover:bg-[var(--surface-hover)]"
                  >
                    <div className="min-w-0">
                      <p className="truncate text-sm font-bold capitalize">
                        {job.type.replaceAll("-", " ")}
                      </p>
                      <p className="truncate text-xs text-[var(--faint-foreground)]">
                        {job.message || job.phase || `Job ${job.id}`}
                      </p>
                    </div>
                    <div className="shrink-0 text-right">
                      <Badge tone={jobTone(job.status)}>{job.status}</Badge>
                      <p className="mt-1 text-[10px] text-[var(--faint-foreground)]">
                        {formatTime(job.createdAt)}
                      </p>
                    </div>
                  </li>
                ))}
              </ol>
            )}
          </CardContent>
        </Card>
      </div>
    </section>
  );
}

function HealthRow({
  icon: Icon,
  label,
  value,
  status,
}: {
  icon: typeof CheckCircle2;
  label: string;
  value: string;
  status: HealthStatus;
}) {
  const presentation = {
    healthy: { label: "Healthy", tone: "good" as const },
    error: { label: "Needs attention", tone: "warn" as const },
    unknown: { label: "Not checked", tone: "neutral" as const },
  }[status];

  return (
    <div className="flex items-center gap-3 rounded-xl border border-[var(--border)] bg-[var(--background)] px-3.5 py-3">
      <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-[var(--surface-hover)]">
        <Icon className="size-4" />
      </span>
      <div className="min-w-0 flex-1">
        <p className="text-xs font-extrabold">{label}</p>
        <p className="truncate text-xs text-[var(--muted-foreground)]">{value}</p>
      </div>
      <Badge tone={presentation.tone}>{presentation.label}</Badge>
    </div>
  );
}

type HealthStatus = "healthy" | "error" | "unknown";

function healthStatus(ok?: boolean): HealthStatus {
  if (ok === true) return "healthy";
  if (ok === false) return "error";
  return "unknown";
}

function healthTone(value?: boolean): "good" | "warn" | "neutral" {
  if (value === true) return "good";
  if (value === false) return "warn";
  return "neutral";
}

function syncStatusLabel(synced?: boolean) {
  if (synced === true) return "In sync";
  if (synced === false) return "Needs sync";
  return "Sync not checked";
}

function healthMessage(
  health: { ok: boolean; message?: string } | undefined,
  successFallback: string,
) {
  if (!health) return "Not checked in this session";
  if (health.message) return health.message;
  return health.ok ? successFallback : "The check reported an issue";
}

function jobTone(status: string): "neutral" | "good" | "warn" | "danger" | "info" {
  if (status === "succeeded") return "good";
  if (status === "failed") return "danger";
  if (status === "running") return "info";
  if (status === "cancelled") return "warn";
  return "neutral";
}
