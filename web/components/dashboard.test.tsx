import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Dashboard } from "@/components/dashboard";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import type { Draft, Job, Workspace } from "@/lib/models";

const blankManifest = {
  module: "github.com/acme/product",
  skillmod: "1",
  repos: [
    {
      path: "github.com/acme/tools",
      version: "v1.2.0",
      source: { url: "https://github.com/acme/tools.git" },
    },
  ],
  maps: [{ repo: "github.com/acme/tools", dir: "skills/review", alias: "review" }],
  replaces: [],
  disables: [],
};

const workspace: Workspace = {
  root: "/work/acme/product",
  module: "github.com/acme/product",
  layers: {
    repo: {
      scope: "repo",
      path: "/work/acme/product/skill.mod",
      present: true,
      revision: "repo-sha",
      manifest: blankManifest,
    },
    local: {
      scope: "local",
      path: "/work/acme/product/skill.local.mod",
      present: false,
      revision: "missing-local",
      manifest: { repos: [], maps: [], replaces: [], disables: [] },
    },
    user: {
      scope: "user",
      path: "/home/test/.config/skillmod/skill.mod",
      present: false,
      revision: "missing-user",
      manifest: { repos: [], maps: [], replaces: [], disables: [] },
    },
  },
  effective: blankManifest,
  skills: [
    {
      alias: "review",
      name: "Review",
      repo: "github.com/acme/tools",
      dir: "skills/review",
      scope: "repo",
      linked: true,
      enabled: true,
    },
  ],
  provenance: {
    "repo:github.com/acme/tools": { scope: "repo" },
    "map:review": { scope: "repo" },
  },
  agents: [{ name: "codex", path: ".codex/skills", detected: true }],
  health: {
    synced: true,
    cache: { ok: true, message: "Snapshots verified" },
    links: { ok: true, message: "Links current" },
  },
};

let drafts: Partial<Record<"repo" | "local" | "user", Draft>>;
let jobs: Job[];
let jobRequests: Record<string, Record<string, unknown>>;
let fetchMock: ReturnType<typeof vi.fn>;
let workspaceResponse: Workspace;

function json(value: unknown, status = 200) {
  return Promise.resolve(
    new Response(JSON.stringify(value), {
      status,
      headers: { "Content-Type": "application/json" },
    }),
  );
}

function makeDraft(scope: Draft["scope"], revision = 1): Draft {
  return {
    scope,
    revision,
    sourceRevision: workspaceResponse.layers[scope].revision,
    manifest: structuredClone(workspaceResponse.layers[scope].manifest),
    updatedAt: "2026-08-20T01:00:00Z",
  };
}

beforeEach(() => {
  window.sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  workspaceResponse = structuredClone(workspace);
  drafts = {};
  jobs = [];
  jobRequests = {};
  fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const method = init?.method ?? "GET";
    if (url === "/api/v1/workspace") return json(workspaceResponse);
    if (url === "/api/v1/jobs" && method === "GET") return json({ jobs });
    const draftMatch = url.match(/^\/api\/v1\/drafts\/(repo|local|user)$/);
    if (draftMatch && method === "GET") {
      const draft = drafts[draftMatch[1] as keyof typeof drafts];
      return draft
        ? json(draft)
        : json({ error: { code: "not_found", message: "No draft" } }, 404);
    }
    if (draftMatch && method === "PUT") {
      const scope = draftMatch[1] as "repo" | "local" | "user";
      const body = JSON.parse(String(init?.body));
      const currentRevision = drafts[scope]?.revision ?? 0;
      if (body.draftRevision !== undefined && body.draftRevision !== currentRevision) {
        return json(
          {
            error: {
              code: "revision_conflict",
              message: "draft revision does not match",
              details: { currentRevision },
            },
          },
          409,
        );
      }
      const draft: Draft = {
        scope,
        revision: (drafts[scope]?.revision ?? 0) + 1,
        sourceRevision: body.sourceRevision,
        manifest: body.manifest,
        updatedAt: "2026-08-20T01:00:00Z",
      };
      drafts[scope] = draft;
      return json(draft);
    }
    if (draftMatch && method === "DELETE") {
      const scope = draftMatch[1] as "repo" | "local" | "user";
      const body = JSON.parse(String(init?.body));
      if (body.draftRevision !== drafts[scope]?.revision) {
        return json(
          {
            error: {
              code: "revision_conflict",
              message: "draft revision does not match",
              details: { currentRevision: drafts[scope]?.revision ?? 0 },
            },
          },
          409,
        );
      }
      delete drafts[scope];
      return Promise.resolve(new Response(null, { status: 204 }));
    }
    const applyMatch = url.match(/^\/api\/v1\/drafts\/(repo|local|user)\/apply$/);
    if (applyMatch && method === "POST") {
      const request = JSON.parse(String(init?.body));
      const scope = applyMatch[1] as "repo" | "local" | "user";
      if (request.draftRevision !== drafts[scope]?.revision) {
        return json(
          {
            error: {
              code: "revision_conflict",
              message: "draft revision does not match",
              details: { currentRevision: drafts[scope]?.revision ?? 0 },
            },
          },
          409,
        );
      }
      const job: Job = {
        id: `job-${jobs.length + 1}`,
        type: "apply",
        status: "queued",
        createdAt: "2026-08-20T01:00:00Z",
        logs: [],
        request,
      };
      jobs = [job, ...jobs];
      return json({ job }, 202);
    }
    if (url === "/api/v1/operations" && method === "POST") {
      const request = JSON.parse(String(init?.body));
      const job: Job = {
        id: `job-${jobs.length + 1}`,
        type: request.type,
        status: "queued",
        createdAt: "2026-08-20T01:00:00Z",
        logs: [],
      };
      jobRequests[job.id] = request;
      jobs = [job, ...jobs];
      return json({ job }, 202);
    }
    const jobMatch = url.match(/^\/api\/v1\/jobs\/(.+)$/);
    if (jobMatch && method === "GET") {
      const retained = jobs.find((job) => job.id === jobMatch[1]);
      if (retained?.request || retained?.result !== undefined || retained?.error) {
        return json(retained);
      }
      const request = jobRequests[jobMatch[1]] ?? {};
      const type = request.type as string;
      const result =
        type === "resolve"
          ? { version: request.query === "latest" ? "v2.4.0" : request.query }
          : type === "skill-discovery"
            ? [
                {
                  dir: "skills/audit",
                  name: "Audit",
                  description: "Find correctness and security issues",
                },
              ]
            : type === "diff"
              ? {
                  repository: request.repo,
                  fromVersion: request.from,
                  toVersion: request.to,
                  changes: [{ path: "SKILL.md", status: "modified" }],
                }
              : {};
      return json({
        id: jobMatch[1],
        type,
        status: "succeeded",
        createdAt: "2026-08-20T01:00:00Z",
        completedAt: "2026-08-20T01:00:01Z",
        result,
        logs: [],
      });
    }
    if (/^\/api\/v1\/jobs\/.+/.test(url) && method === "DELETE") {
      return Promise.resolve(new Response(null, { status: 204 }));
    }
    return json({ error: { code: "not_found", message: url } }, 404);
  });
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("Dashboard", () => {
  it("shows workspace health and accessible section navigation", async () => {
    render(<Dashboard />);

    expect(await screen.findByText("Everything in one place")).toBeVisible();
    expect(screen.getByRole("tablist", { name: "Skillmod sections" })).toBeVisible();
    expect(screen.getByText("Snapshots verified")).toBeVisible();
    expect(screen.getByText("Links current")).toBeVisible();
  });

  it("stages a repository without writing the manifest directly", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Repositories" }));
    await user.type(screen.getByLabelText("Repository path"), "github.com/acme/more-skills");
    await user.type(
      screen.getByLabelText("Git URL or path", { selector: "#repo-source" }),
      "https://github.com/acme/more-skills.git",
    );
    await user.click(screen.getByRole("button", { name: "Resolve & add to draft" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/repo" && init?.method === "PUT",
      );
      expect(put).toBeDefined();
      expect(JSON.parse(String(put?.[1]?.body)).manifest.repos).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            path: "github.com/acme/more-skills",
            version: "v2.4.0",
          }),
        ]),
      );
    });
    const resolve = fetchMock.mock.calls.find(
      ([url, init]) =>
        url === "/api/v1/operations" &&
        init?.method === "POST" &&
        JSON.parse(String(init.body)).type === "resolve",
    );
    expect(JSON.parse(String(resolve?.[1]?.body))).toMatchObject({
      repo: "github.com/acme/more-skills",
      query: "latest",
      source: { url: "https://github.com/acme/more-skills.git" },
    });
    expect(screen.getByRole("status")).toHaveTextContent("Repository draft saved");
    expect(screen.getByRole("heading", { name: "Repository draft changes" })).toBeVisible();
    expect(screen.getByText("github.com/acme/more-skills")).toBeVisible();
    expect(screen.getByText("added")).toBeVisible();
  });

  it("reports whitespace-only repository fields beside the form", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Repositories" }));

    const repositoryPath = screen.getByLabelText("Repository path");
    const source = screen.getByLabelText("Git URL or path", { selector: "#repo-source" });
    await user.type(repositoryPath, "   ");
    await user.type(source, "https://github.com/acme/tools.git");
    await user.click(screen.getByRole("button", { name: "Resolve & add to draft" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Enter the repository identity");
    expect(repositoryPath).toHaveFocus();

    await user.clear(repositoryPath);
    await user.type(repositoryPath, "github.com/acme/new-tools");
    await user.clear(source);
    await user.type(source, "   ");
    await user.click(screen.getByRole("button", { name: "Resolve & add to draft" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Enter a Git URL or local repository path");
    expect(source).toHaveFocus();
    expect(
      fetchMock.mock.calls.some(
        ([url, init]) => url === "/api/v1/operations" && init?.method === "POST",
      ),
    ).toBe(false);
  });

  it("keeps repository identity read-only while editing a source", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Repositories" }));
    await user.click(screen.getByRole("button", { name: "Edit github.com/acme/tools" }));

    expect(screen.getByLabelText("Repository path")).toHaveValue("github.com/acme/tools");
    expect(screen.getByLabelText("Repository path")).toHaveAttribute("readonly");
    expect(screen.getByText(/Repository identities are stable/)).toBeVisible();
  });

  it("checks updates in every effective owning layer", async () => {
    const localRepository = {
      path: "github.com/acme/local-tools",
      version: "v2.0.0",
      source: { url: "https://github.com/acme/local-tools.git" },
    };
    workspaceResponse.layers.local.present = true;
    workspaceResponse.layers.local.manifest.repos = [localRepository];
    workspaceResponse.effective.repos = [...workspaceResponse.effective.repos, localRepository];
    workspaceResponse.provenance = {
      ...workspaceResponse.provenance,
      "repo:github.com/acme/local-tools": { scope: "local" },
    };
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Repositories" }));
    await user.click(screen.getByRole("button", { name: "Check all" }));

    await waitFor(() => {
      const requests = fetchMock.mock.calls
        .filter(
          ([url, init]) =>
            url === "/api/v1/operations" &&
            init?.method === "POST" &&
            JSON.parse(String(init.body)).type === "update-check",
        )
        .map(([, init]) => JSON.parse(String(init?.body)).scope)
        .sort();
      expect(requests).toEqual(["local", "repo"]);
    });
  });

  it("discovers skills using the selected repository pin and source", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.selectOptions(
      screen.getByLabelText("Repository", { selector: "#discover-repo" }),
      "github.com/acme/tools",
    );
    expect(screen.getByLabelText("Version")).toHaveValue("v1.2.0");
    expect(screen.getByLabelText("Git URL or path", { selector: "#discover-source" })).toHaveValue(
      "https://github.com/acme/tools.git",
    );
    await user.click(screen.getByRole("button", { name: "Discover skills" }));

    expect(await screen.findByText("Audit")).toBeVisible();
    const request = fetchMock.mock.calls.find(
      ([url, init]) =>
        url === "/api/v1/operations" &&
        init?.method === "POST" &&
        JSON.parse(String(init.body)).type === "skill-discovery",
    );
    expect(JSON.parse(String(request?.[1]?.body))).toMatchObject({
      repo: "github.com/acme/tools",
      query: "v1.2.0",
      source: { url: "https://github.com/acme/tools.git" },
    });
  });

  it("invalidates discovery results when their repository snapshot changes", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));

    const repository = screen.getByLabelText("Repository", { selector: "#discover-repo" });
    await user.selectOptions(repository, "github.com/acme/tools");
    await user.click(screen.getByRole("button", { name: "Discover skills" }));
    expect(await screen.findByText("Audit")).toBeVisible();
    expect(screen.getByRole("button", { name: "Map" })).toBeEnabled();

    await user.selectOptions(repository, "");
    expect(screen.queryByText("Audit")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Map" })).not.toBeInTheDocument();
  });

  it("places a disable above the owning map and keeps overlays header-free", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.click(screen.getByRole("switch", { name: "Disable review" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      );
      expect(put).toBeDefined();
      const manifest = JSON.parse(String(put?.[1]?.body)).manifest;
      expect(manifest.disables).toContainEqual({ alias: "review" });
      expect(manifest).not.toHaveProperty("module");
      expect(manifest).not.toHaveProperty("skillmod");
    });
  });

  it("keeps a suppressed source mapping visible and removes its disable to re-enable it", async () => {
    const sourceMap = {
      repo: "github.com/acme/tools",
      dir: "skills/review",
      alias: "review",
    };
    workspaceResponse.layers.repo.manifest = {
      ...workspaceResponse.layers.repo.manifest,
      maps: [sourceMap],
    };
    workspaceResponse.layers.local.present = true;
    workspaceResponse.layers.local.manifest.disables = [{ alias: "review" }];
    workspaceResponse.effective = {
      ...workspaceResponse.effective,
      maps: [],
      disables: [{ alias: "review" }],
    };
    workspaceResponse.skills = [];
    workspaceResponse.provenance = {
      ...workspaceResponse.provenance,
      "disable:review": { scope: "local" },
    };
    delete workspaceResponse.provenance["map:review"];

    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));

    expect(screen.getByText("review")).toBeVisible();
    expect(screen.getByText("disabled")).toBeVisible();
    await user.click(screen.getByRole("switch", { name: "Enable review" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      );
      expect(JSON.parse(String(put?.[1]?.body)).manifest.disables).toEqual([]);
    });
  });

  it("atomically replaces a local map with a local disable so a lower map cannot resurface", async () => {
    const lowerMap = {
      repo: "github.com/acme/tools",
      dir: "skills/review-user",
      alias: "review",
    };
    const localMap = {
      repo: "github.com/acme/tools",
      dir: "skills/review-local",
      alias: "review",
    };
    workspaceResponse.layers.user.present = true;
    workspaceResponse.layers.user.manifest.maps = [lowerMap];
    workspaceResponse.layers.local.present = true;
    workspaceResponse.layers.local.manifest.maps = [localMap];
    workspaceResponse.effective.maps = [localMap];
    workspaceResponse.provenance = {
      ...workspaceResponse.provenance,
      "map:review": { scope: "local" },
    };

    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.click(screen.getByRole("switch", { name: "Disable review" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      );
      const manifest = JSON.parse(String(put?.[1]?.body)).manifest;
      expect(manifest.maps).toEqual([]);
      expect(manifest.disables).toEqual([{ alias: "review" }]);
    });
  });

  it("clears a same-layer disable when staging a replacement map", async () => {
    workspaceResponse.layers.local.present = true;
    workspaceResponse.layers.local.manifest.disables = [{ alias: "audit" }];

    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.selectOptions(
      screen.getByLabelText("Repository", { selector: "#skill-repo" }),
      "github.com/acme/tools",
    );
    await user.clear(screen.getByLabelText("Directory"));
    await user.type(screen.getByLabelText("Directory"), "skills/audit");
    await user.type(screen.getByLabelText("Alias"), "audit");
    await user.selectOptions(
      screen.getByLabelText("Configuration layer", { selector: "#skill-scope" }),
      "local",
    );
    await user.click(screen.getByRole("button", { name: "Add to draft" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      );
      const manifest = JSON.parse(String(put?.[1]?.body)).manifest;
      expect(manifest.maps).toContainEqual({
        repo: "github.com/acme/tools",
        dir: "skills/audit",
        alias: "audit",
      });
      expect(manifest.disables).not.toContainEqual({ alias: "audit" });
    });
    const staged = screen.getByRole("region", { name: "Staged skill changes" });
    expect(staged).toHaveTextContent("mapping added");
    expect(staged).toHaveTextContent("enabled");
    expect(staged).toHaveTextContent("audit");
  });

  it("suppresses a lower mapping when removing its higher-precedence override", async () => {
    const lowerMap = {
      repo: "github.com/acme/tools",
      dir: "skills/review-user",
      alias: "review",
    };
    workspaceResponse.layers.user.present = true;
    workspaceResponse.layers.user.manifest.maps = [lowerMap];

    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.click(screen.getByRole("button", { name: "Remove mapping review" }));

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/repo" && init?.method === "PUT",
      );
      const manifest = JSON.parse(String(put?.[1]?.body)).manifest;
      expect(manifest.maps).toEqual([]);
      expect(manifest.disables).toContainEqual({ alias: "review" });
    });
  });

  it("validates manifest JSON before creating a draft", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const editor = screen.getByLabelText("Structured manifest JSON");
    await user.clear(editor);
    await user.type(editor, "not json");
    await user.click(screen.getByRole("button", { name: "Save draft" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(/unexpected token|json/i);
    expect(
      fetchMock.mock.calls.some(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      ),
    ).toBe(false);
  });

  it("requires confirmation before queueing tidy", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("button", { name: /Tidy/ }));
    expect(screen.getByRole("dialog", { name: "Tidy this workspace?" })).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Queue tidy" }));

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/operations" && init?.method === "POST",
      );
      expect(call).toBeDefined();
      expect(JSON.parse(String(call?.[1]?.body))).toMatchObject({
        type: "tidy",
        confirmed: true,
      });
    });
  });

  it("queues a diff with repository, versions, and source", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.selectOptions(
      screen.getByLabelText("Repository", { selector: "#diff-repo" }),
      "github.com/acme/tools",
    );
    await user.clear(screen.getByLabelText("To"));
    await user.type(screen.getByLabelText("To"), "v1.4.0");
    await user.click(screen.getByRole("button", { name: "Queue diff" }));

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(
        ([url, init]) =>
          url === "/api/v1/operations" &&
          init?.method === "POST" &&
          JSON.parse(String(init.body)).type === "diff",
      );
      expect(JSON.parse(String(call?.[1]?.body))).toMatchObject({
        repo: "github.com/acme/tools",
        from: "v1.2.0",
        to: "v1.4.0",
        source: { url: "https://github.com/acme/tools.git" },
        content: true,
      });
    });
  });

  it("offers cancellation for queued work", async () => {
    jobs = [
      {
        id: "job-active",
        type: "sync",
        status: "running",
        phase: "projecting skills",
        createdAt: "2026-08-20T01:00:00Z",
        logs: ["download complete"],
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));

    await waitFor(() =>
      expect(fetchMock).toHaveBeenCalledWith(
        "/api/v1/jobs/job-active",
        expect.objectContaining({ method: "DELETE" }),
      ),
    );
  });

  it("retries a failed operation from its retained structured request", async () => {
    jobs = [
      {
        id: "job-failed",
        type: "download",
        status: "failed",
        createdAt: "2026-08-20T01:00:00Z",
        completedAt: "2026-08-20T01:00:01Z",
        error: { message: "network unavailable" },
        logs: ["fetch failed"],
        request: { type: "download", offline: false, frozen: true },
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("button", { name: "Retry" }));

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(
        ([url, init]) =>
          url === "/api/v1/operations" &&
          init?.method === "POST" &&
          JSON.parse(String(init.body)).type === "download",
      );
      expect(JSON.parse(String(call?.[1]?.body))).toMatchObject({
        type: "download",
        offline: false,
        frozen: true,
      });
    });
  });

  it("retries only sync after an apply wrote the manifest but failed during sync", async () => {
    jobs = [
      {
        id: "job-apply-failed",
        type: "apply",
        status: "failed",
        createdAt: "2026-08-20T01:00:00Z",
        completedAt: "2026-08-20T01:00:01Z",
        error: { message: "projection failed" },
        result: { applied: true, scope: "repo" },
        logs: ["manifest written", "projection failed"],
        request: {
          draftRevision: 2,
          sourceRevision: "repo-sha",
          agents: ["codex"],
          offline: true,
          frozen: false,
        },
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("button", { name: "Retry" }));

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/operations" && init?.method === "POST",
      );
      expect(JSON.parse(String(call?.[1]?.body))).toMatchObject({
        type: "sync",
        agents: ["codex"],
        offline: true,
        frozen: false,
      });
    });
  });

  it("does not offer retry for completed or cancelled jobs", async () => {
    jobs = [
      {
        id: "job-done",
        type: "verify",
        status: "succeeded",
        createdAt: "2026-08-20T01:00:00Z",
        logs: [],
        request: { type: "verify" },
      },
      {
        id: "job-cancelled",
        type: "download",
        status: "cancelled",
        createdAt: "2026-08-20T01:00:00Z",
        logs: [],
        request: { type: "download" },
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));

    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
  });

  it("does not offer a no-op retry for an apply that failed before writing", async () => {
    jobs = [
      {
        id: "job-apply-conflict",
        type: "apply",
        scope: "local",
        status: "failed",
        createdAt: "2026-08-20T01:00:00Z",
        error: { message: "draft revision does not match" },
        result: { applied: false },
        request: {
          draftRevision: 2,
          sourceRevision: "missing-local",
        },
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));

    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(screen.getByText("Open for failure details", { exact: false })).toBeVisible();
  });

  it("never reports a cancelled post-write apply as synced", async () => {
    jobs = [
      {
        id: "job-apply-cancelled",
        type: "apply",
        scope: "repo",
        status: "cancelled",
        createdAt: "2026-08-20T01:00:00Z",
        completedAt: "2026-08-20T01:00:01Z",
        result: { applied: true },
        request: {
          draftRevision: 2,
          sourceRevision: "repo-sha",
        },
      },
    ];
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("button", { name: /applycancelled/i }));

    expect(screen.getByText(/manifest was applied/i)).toHaveTextContent(
      "Sync still needs attention.",
    );
    expect(screen.queryByText("Skills were synced.")).not.toBeInTheDocument();
  });

  it("restores a valid hash tab and keeps form state mounted across navigation", async () => {
    window.sessionStorage.setItem("skillmod.active-tab", "skills");
    window.history.replaceState(null, "", "/#repositories");
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");

    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "Repositories" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    const repositoryPath = screen.getByLabelText("Repository path");
    await user.type(repositoryPath, "github.com/acme/preserved");
    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.click(screen.getByRole("tab", { name: "Repositories" }));

    expect(repositoryPath).toHaveValue("github.com/acme/preserved");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    expect(window.location.hash).toBe("#operations");
    expect(window.sessionStorage.getItem("skillmod.active-tab")).toBe("operations");
  });

  it("uses a valid session tab when the URL hash is not a dashboard section", async () => {
    window.sessionStorage.setItem("skillmod.active-tab", "overrides");
    window.history.replaceState(null, "", "/#not-a-section");

    render(<Dashboard />);
    await screen.findByText("Everything in one place");

    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "Overrides" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
  });

  it("announces loading, provides a working skip link, and labels every panel heading", async () => {
    let resolveWorkspace!: (response: Response) => void;
    fetchMock.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          resolveWorkspace = resolve;
        }),
    );
    const user = userEvent.setup();

    render(<Dashboard />);
    expect(screen.getByRole("main", { name: "Loading workspace" })).toHaveAttribute(
      "aria-busy",
      "true",
    );
    expect(screen.getByRole("status")).toHaveTextContent("Loading workspace");

    resolveWorkspace(
      new Response(JSON.stringify(workspaceResponse), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
    await screen.findByText("Everything in one place");

    const skipLink = screen.getByRole("link", { name: "Skip to workspace content" });
    expect(skipLink).toHaveAttribute("href", "#workspace-content");
    await user.click(skipLink);
    expect(screen.getByRole("main")).toHaveFocus();

    const panels = [
      ["Overview", "Everything in one place", "overview-title"],
      ["Repositories", "Repositories", "repositories-title"],
      ["Skills", "Skills", "skills-title"],
      ["Overrides", "Overrides & drafts", "overrides-title"],
      ["Operations", "Operations", "operations-title"],
    ] as const;
    for (const [tab, headingName, id] of panels) {
      await user.click(screen.getByRole("tab", { name: tab }));
      const heading = screen.getByRole("heading", { level: 1, name: headingName });
      expect(heading).toHaveAttribute("id", id);
      expect(heading.closest("section")).toHaveAttribute("aria-labelledby", id);
    }
  });

  it("shows unknown health honestly and counts only confirmed links", async () => {
    workspaceResponse.health = undefined;
    workspaceResponse.skills = workspaceResponse.skills?.map((skill) => ({
      ...skill,
      linked: undefined,
    }));

    render(<Dashboard />);
    await screen.findByText("Everything in one place");

    expect(screen.getByText("sync unknown")).toBeVisible();
    expect(screen.getByText("Sync not checked")).toBeVisible();
    expect(screen.getAllByText("Not checked in this session")).toHaveLength(2);
    expect(screen.getAllByText("Not checked")).toHaveLength(2);
    const linkMetric = screen.getByText("Active links").parentElement;
    expect(linkMetric).not.toBeNull();
    expect(within(linkMetric as HTMLElement).getByText("0")).toBeVisible();
    expect(screen.queryByText("Verified snapshots available")).not.toBeInTheDocument();
    expect(screen.queryByText("Projection matches the manifest")).not.toBeInTheDocument();
  });

  it("keeps unapplied drafts and active jobs visible with review and apply navigation", async () => {
    drafts.local = makeDraft("local", 3);
    jobs = [
      {
        id: "job-active",
        type: "sync",
        status: "running",
        createdAt: "2026-08-20T01:00:00Z",
        logs: [],
      },
    ];
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");

    const status = screen.getByRole("region", { name: "Workspace status" });
    expect(status).toHaveTextContent("1 unapplied draft");
    expect(status).toHaveTextContent("local r3");
    expect(status).toHaveTextContent("1 job is queued or running");

    await user.click(within(status).getByRole("button", { name: "Review drafts" }));
    expect(screen.getByRole("tab", { name: "Overrides" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("radio", { name: "Local" })).toBeChecked();

    await user.click(within(status).getByRole("button", { name: /Review & apply/ }));
    expect(screen.getByRole("tab", { name: "Operations" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("guides an empty workspace directly to the repository form", async () => {
    const emptyRepoManifest = {
      module: blankManifest.module,
      skillmod: "1",
      repos: [],
      maps: [],
      replaces: [],
      disables: [],
    };
    workspaceResponse.layers.repo.manifest = emptyRepoManifest;
    workspaceResponse.effective = emptyRepoManifest;
    workspaceResponse.skills = [];
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("button", { name: /Add a repository/ }));

    expect(screen.getByRole("tab", { name: "Repositories" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await waitFor(() => expect(screen.getByLabelText("Repository path")).toHaveFocus());
  });

  it("blocks stale apply until structured editor changes are saved", async () => {
    drafts.local = makeDraft("local", 1);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const overrides = screen.getByRole("region", { name: "Overrides & drafts" });
    const editor = within(overrides).getByLabelText("Structured manifest JSON");
    const nextManifest = {
      repos: [],
      maps: [],
      replaces: [{ repo: "github.com/acme/tools", localPath: "../tools" }],
      disables: [],
    };
    fireEvent.change(editor, { target: { value: `${JSON.stringify(nextManifest, null, 2)}\n` } });

    const apply = within(overrides).getByRole("button", { name: "Apply & sync" });
    expect(apply).toBeDisabled();
    expect(within(overrides).getByText("Unsaved text")).toBeVisible();
    expect(within(overrides).getByText(/Save the editor changes/)).toBeVisible();

    await user.click(within(overrides).getByRole("button", { name: "Save draft" }));
    await waitFor(() => expect(apply).toBeEnabled());
    expect(drafts.local?.revision).toBe(2);
    await user.click(apply);

    await waitFor(() => {
      const request = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local/apply" && init?.method === "POST",
      );
      expect(JSON.parse(String(request?.[1]?.body))).toMatchObject({
        draftRevision: 2,
        sourceRevision: "missing-local",
      });
    });
  });

  it("keeps unsaved manifest text safe across panels", async () => {
    drafts.local = makeDraft("local", 1);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const editor = screen.getByLabelText("Structured manifest JSON");
    fireEvent.change(editor, { target: { value: "{\n  \"repos\": []\n}" } });

    await user.click(screen.getByRole("tab", { name: "Operations" }));
    expect(screen.getByRole("button", { name: /Updates/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: /local draft/i })).toBeDisabled();
    expect(screen.getByText(/Save unsaved manifest text in Overrides/)).toBeVisible();
    expect(
      fetchMock.mock.calls.some(
        ([url, init]) => url === "/api/v1/operations" && init?.method === "POST",
      ),
    ).toBe(false);

    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    expect(screen.getByLabelText("Structured manifest JSON")).toHaveValue(
      "{\n  \"repos\": []\n}",
    );
  });

  it("does not let another panel replace a layer with unsaved manifest text", async () => {
    drafts.local = makeDraft("local", 1);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const editor = screen.getByLabelText("Structured manifest JSON");
    fireEvent.change(editor, { target: { value: "{\n  \"repos\": []\n}" } });

    await user.click(screen.getByRole("tab", { name: "Skills" }));
    await user.click(screen.getByRole("switch", { name: "Disable review" }));
    expect(
      await screen.findByText(/Save or discard the unsaved local manifest text/i),
    ).toBeVisible();
    expect(
      fetchMock.mock.calls.some(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
      ),
    ).toBe(false);

    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    expect(screen.getByLabelText("Structured manifest JSON")).toHaveValue(
      "{\n  \"repos\": []\n}",
    );
  });

  it("locks a layer editor while its update check can replace the draft", async () => {
    drafts.local = makeDraft("local", 1);
    jobs = [
      {
        id: "job-local-updates",
        type: "update-check",
        scope: "local",
        status: "running",
        phase: "checking versions",
        createdAt: "2026-08-20T01:00:00Z",
      },
    ];
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));

    expect(screen.getByLabelText("Structured manifest JSON")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Save draft" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Apply & sync" })).toBeDisabled();
  });

  it("rejects a full-manifest save when the reviewed draft revision is stale", async () => {
    drafts.local = makeDraft("local", 1);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const editor = screen.getByLabelText("Structured manifest JSON");
    const edited = "{\n  \"repos\": [],\n  \"maps\": [],\n  \"replaces\": [],\n  \"disables\": []\n}";
    fireEvent.change(editor, { target: { value: edited } });

    // Simulate another tab advancing the in-memory server draft while this
    // browser continues to display revision 1.
    drafts.local = makeDraft("local", 2);
    await user.click(screen.getByRole("button", { name: "Save draft" }));

    expect(
      await screen.findByText(/manifest or shared draft changed since you reviewed it/i),
    ).toBeVisible();
    expect(editor).toHaveValue(edited);
    const put = fetchMock.mock.calls.find(
      ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "PUT",
    );
    expect(JSON.parse(String(put?.[1]?.body))).toMatchObject({ draftRevision: 1 });
    expect(drafts.local?.revision).toBe(2);
  });

  it("applies and discards only the draft revision displayed to the user", async () => {
    drafts.local = makeDraft("local", 4);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));

    // The server has moved to r5, but this browser still displays r4. Apply
    // must send r4 and receive a conflict instead of silently applying r5.
    drafts.local = makeDraft("local", 5);
    await user.click(screen.getByRole("button", { name: /local draft/i }));
    expect(
      await screen.findByText(/manifest or shared draft changed since you reviewed it/i),
    ).toBeVisible();
    const apply = fetchMock.mock.calls.find(
      ([url, init]) => url === "/api/v1/drafts/local/apply" && init?.method === "POST",
    );
    expect(JSON.parse(String(apply?.[1]?.body))).toMatchObject({ draftRevision: 4 });

    // Refreshing the page state is outside this hook test, so start a fresh
    // render for the matching discard case.
  });

  it("sends the displayed draft revision when discarding", async () => {
    drafts.local = makeDraft("local", 7);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    await user.click(screen.getByRole("button", { name: "Discard draft" }));
    const dialog = screen.getByRole("dialog", { name: "Discard the local draft?" });
    await user.click(within(dialog).getByRole("button", { name: "Discard draft" }));

    await waitFor(() => {
      const request = fetchMock.mock.calls.find(
        ([url, init]) => url === "/api/v1/drafts/local" && init?.method === "DELETE",
      );
      expect(JSON.parse(String(request?.[1]?.body))).toEqual({ draftRevision: 7 });
    });
  });

  it("merges global run settings only into operations that support them", async () => {
    const user = userEvent.setup();
    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Operations" }));
    await user.click(screen.getByRole("switch", { name: "Offline" }));
    await user.click(screen.getByRole("switch", { name: "Frozen" }));
    await user.click(screen.getByRole("button", { name: /^Sync/ }));

    await waitFor(() => {
      const sync = fetchMock.mock.calls.find(
        ([url, init]) =>
          url === "/api/v1/operations" &&
          init?.method === "POST" &&
          JSON.parse(String(init.body)).type === "sync",
      );
      expect(JSON.parse(String(sync?.[1]?.body))).toMatchObject({
        type: "sync",
        offline: true,
        frozen: true,
      });
    });

    await user.click(screen.getByRole("tab", { name: "Repositories" }));
    await user.click(
      screen.getByRole("button", { name: "Versions for github.com/acme/tools" }),
    );
    await waitFor(() => {
      const list = fetchMock.mock.calls.find(
        ([url, init]) =>
          url === "/api/v1/operations" &&
          init?.method === "POST" &&
          JSON.parse(String(init.body)).type === "version-list",
      );
      const request = JSON.parse(String(list?.[1]?.body));
      expect(request).toMatchObject({ type: "version-list", offline: true });
      expect(request).not.toHaveProperty("frozen");
      expect(request).not.toHaveProperty("agents");
    });
  });

  it("confirms before switching layers with unsaved editor text", async () => {
    drafts.local = makeDraft("local", 2);
    const user = userEvent.setup();

    render(<Dashboard />);
    await screen.findByText("Everything in one place");
    await user.click(screen.getByRole("tab", { name: "Overrides" }));
    const editor = screen.getByLabelText("Structured manifest JSON");
    fireEvent.change(editor, { target: { value: "{\n  \"repos\": []\n}" } });
    await user.click(screen.getByRole("radio", { name: "Repository" }));

    expect(screen.getByRole("dialog", { name: "Discard unsaved editor changes?" })).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("radio", { name: "Local" })).toBeChecked();
    expect(screen.getByLabelText("Structured manifest JSON")).toHaveValue(
      "{\n  \"repos\": []\n}",
    );

    await user.click(screen.getByRole("radio", { name: "Repository" }));
    await user.click(screen.getByRole("button", { name: "Switch layer" }));
    await waitFor(() => expect(screen.getByRole("radio", { name: "Repository" })).toBeChecked());
    expect(screen.queryByRole("dialog", { name: "Discard unsaved editor changes?" })).not.toBeInTheDocument();
  });

  it("keeps an asynchronous confirmation open until the action succeeds", async () => {
    let resolveFirst!: (value: boolean) => void;
    const onConfirm = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<boolean>((resolve) => {
            resolveFirst = resolve;
          }),
      )
      .mockResolvedValueOnce(true);

    function DialogHarness() {
      const [open, setOpen] = useState(true);
      return (
        <ConfirmDialog
          open={open}
          onOpenChange={setOpen}
          title="Confirm the action"
          description="Wait for completion before closing."
          confirmLabel="Continue"
          onConfirm={onConfirm}
        />
      );
    }

    const user = userEvent.setup();
    render(<DialogHarness />);
    await user.click(screen.getByRole("button", { name: "Continue" }));

    expect(screen.getByRole("dialog", { name: "Confirm the action" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Working…" })).toBeDisabled();
    expect(onConfirm).toHaveBeenCalledTimes(1);
    resolveFirst(false);
    await waitFor(() => expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled());
    expect(screen.getByRole("dialog", { name: "Confirm the action" })).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Confirm the action" })).not.toBeInTheDocument(),
    );
  });
});
