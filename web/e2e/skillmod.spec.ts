import { execFileSync, spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { once } from "node:events";
import { access, chmod, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";

import { expect, test, type Page } from "@playwright/test";

const repositoryPath = "example.com/acme/ui-smoke";

type Job = {
  id: string;
  type: string;
  status: "queued" | "running" | "succeeded" | "failed" | "cancelled";
  result?: unknown;
  error?: { code?: string; message: string };
};

type Draft = {
  manifest: {
    repos: { path: string; version: string; source?: { url: string } }[];
    maps: { repo: string; dir: string; alias: string }[];
    replaces: { repo: string; localPath: string }[];
  };
};

type Workspace = {
  effective: Draft["manifest"];
  health?: { synced?: boolean };
};

let fixtureRoot = "";
let sourceRepo = "";
let replacementRepo = "";
let consumer = "";
let baseURL = "";
let serverProcess: ChildProcessWithoutNullStreams | undefined;
let serverOutput = "";

test.beforeAll(async () => {
  const binary = path.resolve(
    process.env.SKILLMOD_E2E_BINARY ?? path.join(process.cwd(), "..", "bin", "skillmod"),
  );
  await access(binary);

  fixtureRoot = await mkdtemp(path.join(tmpdir(), "skillmod-ui-e2e-"));
  sourceRepo = path.join(fixtureRoot, "source");
  replacementRepo = path.join(fixtureRoot, "replacement");
  consumer = path.join(fixtureRoot, "consumer");
  const runtimeBin = path.join(fixtureRoot, "runtime-bin");
  await Promise.all([
    mkdir(path.join(sourceRepo, "odd", "layout"), { recursive: true }),
    mkdir(path.join(replacementRepo, "odd", "layout"), { recursive: true }),
    mkdir(consumer, { recursive: true }),
    mkdir(runtimeBin, { recursive: true }),
  ]);

  await writeFile(
    path.join(sourceRepo, "odd", "layout", "SKILL.md"),
    skillDocument("upstream-name", "Version one", "Upstream version one"),
  );
  git(sourceRepo, "init");
  git(sourceRepo, "config", "user.email", "skillmod@example.test");
  git(sourceRepo, "config", "user.name", "Skillmod E2E");
  git(sourceRepo, "add", ".");
  git(sourceRepo, "commit", "-m", "version one");
  git(sourceRepo, "tag", "v1.0.0");

  await writeFile(
    path.join(sourceRepo, "odd", "layout", "SKILL.md"),
    skillDocument("upstream-name", "Version two", "Upstream version two"),
  );
  git(sourceRepo, "add", ".");
  git(sourceRepo, "commit", "-m", "version two");
  git(sourceRepo, "tag", "v1.1.0");

  await writeFile(
    path.join(replacementRepo, "odd", "layout", "SKILL.md"),
    skillDocument("local-upstream", "Local replacement", "Local replacement"),
  );
  await writeFile(
    path.join(consumer, "skill.mod"),
    "module example.com/acme/ui-consumer\nskillmod 1\n",
  );

  const gitExecutable = execFileSync("git", ["--exec-path"], { encoding: "utf8" });
  const gitPath = execFileSync("sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
  await symlink(gitPath, path.join(runtimeBin, "git"));

  const port = await availablePort();
  baseURL = `http://127.0.0.1:${port}/`;
  serverProcess = spawn(binary, ["ui", "--port", String(port), "--no-open"], {
    cwd: consumer,
    env: {
      ...process.env,
      PATH: runtimeBin,
      GIT_EXEC_PATH: gitExecutable.trim(),
      SKILLMODCACHE: path.join(fixtureRoot, "cache"),
      SKILLMODCONFIG: path.join(fixtureRoot, "config"),
      SKILLMODSTATE: path.join(fixtureRoot, "state"),
    },
    stdio: "pipe",
  });
  serverProcess.stdout.on("data", (chunk: Buffer) => {
    serverOutput += chunk.toString();
  });
  serverProcess.stderr.on("data", (chunk: Buffer) => {
    serverOutput += chunk.toString();
  });
  serverProcess.on("exit", (code, signal) => {
    serverOutput += `\n[skillmod ui exited: code=${String(code)} signal=${String(signal)}]\n`;
  });

  await expect
    .poll(async () => {
      if (serverProcess?.exitCode !== null) {
        throw new Error(`skillmod ui exited early (${serverProcess?.exitCode}):\n${serverOutput}`);
      }
      try {
        return (await fetch(baseURL)).status;
      } catch {
        return 0;
      }
    })
    .toBe(200);
});

test.afterAll(async () => {
  let gracefulShutdown = true;
  if (serverProcess?.exitCode === null) {
    serverProcess.kill("SIGINT");
    gracefulShutdown = await waitForProcessExit(serverProcess, 5_000);
    if (!gracefulShutdown) {
      serverProcess.kill("SIGKILL");
      await waitForProcessExit(serverProcess, 5_000);
    }
  }
  if (fixtureRoot) {
    await makeWritable(fixtureRoot);
    await rm(fixtureRoot, { recursive: true, force: true });
  }
  expect(
    gracefulShutdown,
    `skillmod ui did not exit within five seconds of SIGINT:\n${serverOutput}`,
  ).toBe(true);
});

test("manages a real Git-backed skill through the embedded binary", async ({ page }) => {
  expect(serverOutput).toContain(`skillmod UI: ${baseURL}`);
  const shell = await page.request.get(baseURL);
  expect(shell.status()).toBe(200);
  expect(shell.headers()["content-type"]).toContain("text/html");
  expect(shell.headers()["cache-control"]).toBe("no-store");
  expect(shell.headers()["content-security-policy"]).toContain("default-src 'self'");
  const html = await shell.text();
  const staticAsset = html.match(/(?:src|href)="([^"]*\/_next\/static\/[^"]+)"/)?.[1];
  expect(staticAsset).toBeTruthy();
  const asset = await page.request.get(new URL(staticAsset!, baseURL).toString());
  expect(asset.status()).toBe(200);
  expect(asset.headers()["cache-control"]).toBe("public, max-age=31536000, immutable");
  const wrongOrigin = await page.request.post(new URL("/api/v1/operations", baseURL).toString(), {
    data: { type: "sync" },
    headers: { Origin: "http://example.invalid" },
  });
  expect(wrongOrigin.status()).toBe(403);
  expect(await wrongOrigin.json()).toMatchObject({ error: { code: "invalid_origin" } });

  await page.goto(baseURL);
  await expect(page).toHaveTitle("skillmod · Workspace Manager");
  await expect(page.getByRole("heading", { name: "Everything in one place" })).toBeVisible();

  await page.getByRole("tab", { name: "Repositories" }).click();
  const beforeResolve = await jobIDs(page);
  await page.getByLabel("Repository path").fill(repositoryPath);
  await page.getByLabel("Version query").fill("v1.0.0");
  await page.locator("#repo-source").fill(sourceRepo);
  await page.getByRole("button", { name: "Resolve & add to draft" }).click();
  await waitForNewJob(page, "resolve", beforeResolve, "succeeded");
  await expect
    .poll(async () => (await draft(page, "repo"))?.manifest.repos[0]?.version)
    .toBe("v1.0.0");
  await assertServerRunning();

  await page.getByRole("tab", { name: "Operations" }).click();
  const beforeRepoApply = await jobIDs(page);
  await page.getByRole("button", { name: /repo draft/i }).click();
  await waitForNewJob(page, "apply", beforeRepoApply, "succeeded");
  await expect
    .poll(async () => (await workspace(page)).effective.repos[0]?.path)
    .toBe(repositoryPath);

  await page.getByRole("tab", { name: "Skills" }).click();
  await expect(page.locator("#discover-repo")).toContainText(repositoryPath);
  const beforeDiscovery = await jobIDs(page);
  await page.locator("#discover-repo").selectOption(repositoryPath);
  await page.getByRole("button", { name: "Discover skills" }).click();
  await waitForNewJob(page, "skill-discovery", beforeDiscovery, "succeeded");
  await expect(page.getByText("upstream-name", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Map", exact: true }).click();
  await expect(page.locator("#skill-dir")).toHaveValue("odd/layout");
  await page.locator("#skill-alias").fill("ui-smoke");
  await page.getByRole("button", { name: "Add to draft" }).click();
  await expect
    .poll(async () => (await draft(page, "repo"))?.manifest.maps[0]?.alias)
    .toBe("ui-smoke");

  const collision = path.join(consumer, ".agents", "skills", "ui-smoke");
  await mkdir(collision, { recursive: true });
  await writeFile(path.join(collision, "unmanaged.txt"), "do not overwrite\n");
  await page.getByRole("tab", { name: "Operations" }).click();
  const beforeFailedApply = await jobIDs(page);
  await page.getByRole("button", { name: /repo draft/i }).click();
  const failedApply = await waitForNewJob(page, "apply", beforeFailedApply, "failed");
  expect(failedApply.error?.message).toContain("not managed by skillmod");
  expect(await readFile(path.join(consumer, "skill.mod"), "utf8")).toContain(
    'map example.com/acme/ui-smoke "odd/layout" as ui-smoke',
  );

  await rm(collision, { recursive: true, force: true });
  const beforeRetry = await jobIDs(page);
  const retry = page.getByRole("button", { name: "Retry", exact: true });
  await expect(retry).toBeVisible();
  await retry.click();
  await waitForNewJob(page, "sync", beforeRetry, "succeeded");
  const linkedSkill = path.join(consumer, ".agents", "skills", "ui-smoke", "SKILL.md");
  await expect.poll(async () => readFile(linkedSkill, "utf8")).toContain("Upstream version one");

  const beforeDiff = await jobIDs(page);
  await page.locator("#diff-repo").selectOption(repositoryPath);
  await page.getByLabel("To", { exact: true }).fill("v1.1.0");
  await page.getByRole("button", { name: "Queue diff" }).click();
  const diff = await waitForNewJob(page, "diff", beforeDiff, "succeeded");
  expect(diff.result).toMatchObject({
    repository: repositoryPath,
    fromVersion: "v1.0.0",
    toVersion: "v1.1.0",
    changes: [{ path: "odd/layout/SKILL.md", status: "modified" }],
  });
  const diffRow = page.getByRole("button", { name: /diff succeeded/i }).first();
  await expect(diffRow).toBeVisible();
  await diffRow.click();
  const diffOutput = page.locator("pre").filter({ hasText: '"toVersion": "v1.1.0"' });
  await expect(diffOutput).toContainText("odd/layout/SKILL.md");

  await page.getByRole("tab", { name: "Overrides" }).click();
  await page.locator("#replace-repo").selectOption(repositoryPath);
  await page.locator("#replace-path").fill(replacementRepo);
  await page.getByRole("button", { name: "Add replacement" }).click();
  await expect
    .poll(async () => (await draft(page, "local"))?.manifest.replaces[0]?.localPath)
    .toBe(replacementRepo);
  const beforeOverlayApply = await jobIDs(page);
  await page.getByRole("button", { name: "Apply & sync" }).click();
  await waitForNewJob(page, "apply", beforeOverlayApply, "succeeded");
  await expect.poll(async () => readFile(linkedSkill, "utf8")).toContain("Local replacement");

  await page.getByRole("tab", { name: "Operations" }).click();
  const beforeVerify = await jobIDs(page);
  await page.getByRole("button", { name: /^Verify/ }).click();
  await waitForNewJob(page, "verify", beforeVerify, "succeeded");
  await expect.poll(async () => (await workspace(page)).health?.synced).toBe(true);
});

function skillDocument(name: string, description: string, heading: string) {
  return `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${heading}\n`;
}

function git(cwd: string, ...args: string[]) {
  execFileSync("git", args, { cwd, stdio: "pipe" });
}

async function availablePort() {
  const listener = createServer();
  listener.listen(0, "127.0.0.1");
  await once(listener, "listening");
  const address = listener.address();
  if (!address || typeof address === "string") throw new Error("could not allocate a loopback port");
  const port = address.port;
  listener.close();
  await once(listener, "close");
  return port;
}

async function waitForProcessExit(process: ChildProcessWithoutNullStreams, timeout: number) {
  if (process.exitCode !== null || process.signalCode !== null) return true;
  return new Promise<boolean>((resolve) => {
    const finish = (exited: boolean) => {
      clearTimeout(timer);
      process.off("exit", onExit);
      resolve(exited);
    };
    const onExit = () => finish(true);
    const timer = setTimeout(() => finish(false), timeout);
    process.once("exit", onExit);
  });
}

async function jobs(page: Page): Promise<Job[]> {
  return page.evaluate(async () => {
    const response = await fetch("/api/v1/jobs");
    if (!response.ok) throw new Error(`jobs request failed: ${response.status}`);
    const body = (await response.json()) as { jobs: Job[] };
    return body.jobs;
  });
}

async function jobIDs(page: Page) {
  return new Set((await jobs(page)).map((job) => job.id));
}

async function waitForNewJob(
  page: Page,
  type: string,
  previous: Set<string>,
  expectedStatus: Job["status"],
) {
  let match: Job | undefined;
  await expect
    .poll(async () => {
      match = (await jobs(page)).find((job) => job.type === type && !previous.has(job.id));
      return match?.status ?? "missing";
    })
    .toBe(expectedStatus);
  return job(page, match!.id);
}

async function job(page: Page, id: string): Promise<Job> {
  return page.evaluate(async (jobID) => {
    const response = await fetch(`/api/v1/jobs/${encodeURIComponent(jobID)}`);
    if (!response.ok) throw new Error(`job request failed: ${response.status}`);
    return response.json() as Promise<Job>;
  }, id);
}

async function draft(page: Page, scope: "repo" | "local" | "user"): Promise<Draft | null> {
  return page.evaluate(async (selectedScope) => {
    const response = await fetch(`/api/v1/drafts/${selectedScope}`);
    if (response.status === 404) return null;
    if (!response.ok) throw new Error(`draft request failed: ${response.status}`);
    return response.json() as Promise<Draft>;
  }, scope);
}

async function workspace(page: Page): Promise<Workspace> {
  return page.evaluate(async () => {
    const response = await fetch("/api/v1/workspace");
    if (!response.ok) throw new Error(`workspace request failed: ${response.status}`);
    return response.json() as Promise<Workspace>;
  });
}

async function assertServerRunning() {
  if (!serverProcess || serverProcess.exitCode !== null || serverProcess.signalCode !== null) {
    throw new Error(`skillmod ui exited during the smoke test:\n${serverOutput}`);
  }
  try {
    const response = await fetch(baseURL);
    if (!response.ok) throw new Error(`status ${response.status}`);
  } catch (error) {
    throw new Error(`skillmod ui became unavailable (${String(error)}):\n${serverOutput}`);
  }
}

async function makeWritable(root: string): Promise<void> {
  await chmod(root, 0o700).catch(() => undefined);
  const entries = await readdir(root, { withFileTypes: true }).catch(() => []);
  await Promise.all(
    entries.map(async (entry) => {
      const child = path.join(root, entry.name);
      if (entry.isSymbolicLink()) return;
      if (entry.isDirectory()) await makeWritable(child);
      else await chmod(child, 0o600).catch(() => undefined);
    }),
  );
}
