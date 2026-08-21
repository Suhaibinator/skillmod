import type {
  ApiErrorBody,
  ApplyRequest,
  Draft,
  Job,
  Manifest,
  OperationRequest,
  Scope,
  Workspace,
} from "@/lib/models";

const API_ROOT = "/api/v1";
const JSON_HEADERS = { "Content-Type": "application/json" };

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details?: unknown;

  constructor(status: number, body?: Partial<ApiErrorBody["error"]>) {
    super(body?.message || `Request failed (${status})`);
    this.name = "ApiError";
    this.status = status;
    this.code = body?.code || "request_failed";
    this.details = body?.details;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`${API_ROOT}${path}`, {
    ...init,
    headers: {
      Accept: "application/json",
      ...init?.headers,
    },
  });

  if (!response.ok) {
    let body: ApiErrorBody | undefined;
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      // The server normally returns the versioned error envelope. Keep a
      // useful fallback for proxies and interrupted responses.
    }
    throw new ApiError(response.status, body?.error);
  }

  if (response.status === 204) return undefined as T;
  return (await response.json()) as T;
}

export const api = {
  workspace(signal?: AbortSignal) {
    return request<Workspace>("/workspace", { signal });
  },

  async draft(scope: Scope, signal?: AbortSignal) {
    try {
      return await request<Draft>(`/drafts/${scope}`, { signal });
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) return null;
      throw error;
    }
  },

  saveDraft(
    scope: Scope,
    body: {
      draftRevision?: number;
      sourceRevision: string;
      manifest: Manifest;
    },
  ) {
    return request<Draft>(`/drafts/${scope}`, {
      method: "PUT",
      headers: JSON_HEADERS,
      body: JSON.stringify(body),
    });
  },

  deleteDraft(scope: Scope, draftRevision: number) {
    return request<void>(`/drafts/${scope}`, {
      method: "DELETE",
      headers: JSON_HEADERS,
      body: JSON.stringify({ draftRevision }),
    });
  },

  applyDraft(scope: Scope, body: ApplyRequest) {
    return request<{ job: Job }>(`/drafts/${scope}/apply`, {
      method: "POST",
      headers: JSON_HEADERS,
      body: JSON.stringify(body),
    });
  },

  runOperation(body: OperationRequest) {
    return request<{ job: Job }>("/operations", {
      method: "POST",
      headers: JSON_HEADERS,
      body: JSON.stringify(body),
    });
  },

  async jobs(signal?: AbortSignal) {
    const result = await request<{ jobs: Job[] } | Job[]>("/jobs", { signal });
    return Array.isArray(result) ? result : result.jobs;
  },

  job(id: string, signal?: AbortSignal) {
    return request<Job>(`/jobs/${encodeURIComponent(id)}`, { signal });
  },

  cancelJob(id: string) {
    return request<Job | void>(`/jobs/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },
};
