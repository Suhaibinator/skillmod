import { afterEach, describe, expect, it, vi } from "vitest";

import { api, ApiError } from "@/lib/api";

afterEach(() => vi.restoreAllMocks());

describe("API client", () => {
  it("preserves the versioned conflict error envelope", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          error: {
            code: "revision_conflict",
            message: "skill.local.mod changed on disk",
            details: { expected: "old", actual: "new" },
          },
        }),
        { status: 409, headers: { "Content-Type": "application/json" } },
      ),
    );

    const error = await api.workspace().catch((reason) => reason);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({
      status: 409,
      code: "revision_conflict",
      message: "skill.local.mod changed on disk",
      details: { expected: "old", actual: "new" },
    });
  });

  it("normalizes the wrapped jobs response", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          jobs: [
            {
              id: "job-1",
              type: "sync",
              status: "queued",
              createdAt: "2026-08-20T01:00:00Z",
              logs: [],
            },
          ],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );

    await expect(api.jobs()).resolves.toEqual([
      expect.objectContaining({ id: "job-1", status: "queued" }),
    ]);
  });

  it("sends draft revisions and manifests as JSON", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          scope: "repo",
          revision: 3,
          sourceRevision: "sha256:one",
          manifest: { skillmod: "1", repos: [], maps: [], replaces: [], disables: [] },
          updatedAt: "2026-08-20T01:00:00Z",
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );

    await api.saveDraft("repo", {
      draftRevision: 2,
      sourceRevision: "sha256:one",
      manifest: { skillmod: "1", repos: [], maps: [], replaces: [], disables: [] },
    });

    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/drafts/repo",
      expect.objectContaining({
        method: "PUT",
        body: expect.stringContaining('"draftRevision":2'),
      }),
    );
  });

  it("makes draft deletion conditional on the displayed revision", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(null, { status: 204 }),
    );

    await api.deleteDraft("local", 7);

    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/drafts/local",
      expect.objectContaining({
        method: "DELETE",
        headers: expect.objectContaining({ "Content-Type": "application/json" }),
        body: JSON.stringify({ draftRevision: 7 }),
      }),
    );
  });
});
