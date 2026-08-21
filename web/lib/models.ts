export type Scope = "repo" | "local" | "user";

export interface Repository {
  path: string;
  version: string;
  source?: { url: string };
}

export interface SkillMap {
  repo: string;
  dir: string;
  alias: string;
}

export interface Replacement {
  repo: string;
  localPath: string;
}

export interface DisabledSkill {
  alias: string;
}

export interface Manifest {
  module?: string;
  skillmod?: string;
  repos: Repository[];
  maps: SkillMap[];
  replaces: Replacement[];
  disables: DisabledSkill[];
}

export interface WorkspaceLayer {
  scope: Scope;
  path: string;
  present: boolean;
  revision: string;
  manifest: Manifest;
}

export interface Skill {
  alias: string;
  name?: string;
  repo?: string;
  dir?: string;
  source?: string;
  scope?: Scope;
  enabled?: boolean;
  linked?: boolean;
}

export interface Agent {
  name: string;
  path?: string;
  detected?: boolean;
}

export interface HealthState {
  ok: boolean;
  message?: string;
}

export interface Workspace {
  root: string;
  module?: string;
  layers: Record<Scope, WorkspaceLayer>;
  effective: Manifest;
  skills?: Skill[];
  provenance?: Record<string, { scope: Scope; path?: string }>;
  agents?: Agent[];
  health?: {
    synced?: boolean;
    cache?: HealthState;
    links?: HealthState;
  };
}

export interface Draft {
  scope: Scope;
  revision: number;
  sourceRevision: string;
  manifest: Manifest;
  updatedAt: string;
}

export type OperationType =
  | "resolve"
  | "version-list"
  | "skill-discovery"
  | "sync"
  | "download"
  | "update-check"
  | "tidy"
  | "verify"
  | "diff";

export type JobStatus =
  | "queued"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled";

export interface Job {
  id: string;
  type: OperationType | "apply";
  scope?: Scope;
  status: JobStatus;
  phase?: string;
  message?: string;
  createdAt?: string;
  startedAt?: string;
  completedAt?: string;
  result?: unknown;
  error?: { code?: string; message: string; details?: unknown };
  logs?: string[];
  request?: OperationRequest | ApplyRequest;
}

export interface OperationRequest {
  type: OperationType;
  scope?: Scope;
  repo?: string;
  query?: string;
  source?: { url: string };
  from?: string;
  to?: string;
  content?: boolean;
  repositories?: string[];
  agents?: string[];
  offline?: boolean;
  frozen?: boolean;
  confirmed?: boolean;
}

export interface ApplyRequest {
  draftRevision: number;
  sourceRevision: string;
  agents?: string[];
  offline?: boolean;
  frozen?: boolean;
}

export interface ApiErrorBody {
  error: {
    code: string;
    message: string;
    details?: unknown;
  };
}

export function emptyManifest(module?: string): Manifest {
  return {
    module,
    ...(module ? { skillmod: "1" } : {}),
    repos: [],
    maps: [],
    replaces: [],
    disables: [],
  };
}

export function normalizeManifest(
  manifest?: Partial<Manifest>,
  scope?: Scope,
  moduleFallback?: string,
): Manifest {
  const overlay = scope === "local" || scope === "user";
  return {
    module: overlay ? undefined : manifest?.module ?? moduleFallback,
    skillmod: overlay
      ? undefined
      : manifest?.skillmod ?? (scope === "repo" ? "1" : undefined),
    repos: manifest?.repos ?? [],
    maps: manifest?.maps ?? [],
    replaces: manifest?.replaces ?? [],
    disables: manifest?.disables ?? [],
  };
}
