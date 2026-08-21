"use client";

import { FormEvent, useEffect, useRef, useState } from "react";
import {
  Braces,
  FolderSymlink,
  Layers3,
  RotateCcw,
  Save,
  Trash2,
  UploadCloud,
} from "lucide-react";

import { PanelHeading } from "@/components/panels/shared";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Input, Label, Textarea } from "@/components/ui/input";
import type { SkillmodController } from "@/hooks/use-skillmod";
import { normalizeManifest, type Manifest, type Scope } from "@/lib/models";
import { shortPath } from "@/lib/utils";

const scopes: { id: Scope; title: string; note: string }[] = [
  { id: "repo", title: "Repository", note: "Shared; overrides user defaults" },
  { id: "local", title: "Local", note: "Private; highest precedence" },
  { id: "user", title: "User", note: "Personal defaults; lowest precedence" },
];

export function OverridesPanel({ controller }: { controller: SkillmodController }) {
  const {
    workspace,
    drafts,
    updateDraft,
    discardDraft,
    applyDraft,
    runOperation,
    runSettings,
    editorDirtyScopes,
    setEditorDirty,
    isScopeBusy,
    busy,
  } = controller;
  const [scope, setScope] = useState<Scope>(
    () => scopes.find((item) => drafts[item.id])?.id ?? "local",
  );
  const [repo, setRepo] = useState("");
  const [localPath, setLocalPath] = useState("");
  const [replacementError, setReplacementError] = useState<string | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [discardingScope, setDiscardingScope] = useState<Scope | null>(null);
  const [pendingScope, setPendingScope] = useState<Scope | null>(null);
  const replacementPathRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (discardingScope && !drafts[discardingScope]) {
      setEditorDirty(discardingScope, false);
      setConfirmDiscard(false);
      setDiscardingScope(null);
    }
  }, [discardingScope, drafts, setEditorDirty]);

  if (!workspace) return null;

  const draft = drafts[scope];
  const layer = workspace.layers[scope];
  const manifest = normalizeManifest(
    draft?.manifest ?? layer?.manifest,
    scope,
    workspace.module,
  );
  const manifestFingerprint = `${scope}:${draft?.revision ?? "layer"}:${layer?.revision ?? ""}`;
  const editorDirty = editorDirtyScopes[scope];
  const scopeBusy = isScopeBusy(scope);
  const replacementRepos = [...new Set([
    ...workspace.effective.repos.map((item) => item.path),
    ...manifest.repos.map((item) => item.path),
  ])].sort();

  const saveReplacement = async (event: FormEvent) => {
    event.preventDefault();
    const nextRepo = repo.trim();
    const nextPath = localPath.trim();
    if (!nextRepo) {
      setReplacementError("Select the repository this local directory replaces.");
      return;
    }
    if (!nextPath) {
      setReplacementError("Enter a local repository directory.");
      replacementPathRef.current?.focus();
      return;
    }
    setReplacementError(null);
    const saved = await updateDraft(scope, (current) => ({
      ...current,
      replaces: [
        ...current.replaces.filter((item) => item.repo !== nextRepo),
        { repo: nextRepo, localPath: nextPath },
      ],
    }));
    if (saved) {
      setRepo("");
      setLocalPath("");
    } else {
      setReplacementError("The replacement could not be saved. Review the workspace error and try again.");
    }
  };

  const chooseScope = (nextScope: Scope) => {
    if (nextScope === scope) return;
    if (editorDirty) {
      setPendingScope(nextScope);
      return;
    }
    setScope(nextScope);
  };

  const confirmDraftDiscard = async () => {
    setDiscardingScope(scope);
    await discardDraft(scope);
    // The controller currently reports completion through draft state. The
    // effect above closes this dialog only after that state confirms success.
    return false;
  };

  return (
    <section aria-labelledby="overrides-title">
      <PanelHeading
        id="overrides-title"
        eyebrow="Layered configuration"
        title="Overrides & drafts"
        description="Prepare a complete layer in memory, review it, then atomically apply it and queue a sync."
      />

      <fieldset className="mb-4">
        <legend className="text-xs font-extrabold">Configuration layer</legend>
        <p className="mt-1 text-xs text-[var(--muted-foreground)]">
          Precedence is Local, Repository, then User. Higher layers replace matching lower values.
        </p>
        <div className="mt-3 grid gap-2 sm:grid-cols-3">
          {scopes.map((item) => {
            const itemDraft = drafts[item.id];
            const itemLayer = workspace.layers[item.id];
            return (
              <label
                key={item.id}
                className={`relative cursor-pointer rounded-xl border p-3 text-left outline-none transition focus-within:ring-2 focus-within:ring-[var(--ring)] ${
                  scope === item.id
                    ? "border-[var(--accent)] bg-[var(--accent-soft)]"
                    : "border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]"
                }`}
              >
                <input
                  type="radio"
                  name="configuration-layer"
                  value={item.id}
                  checked={scope === item.id}
                  onChange={() => chooseScope(item.id)}
                  aria-label={item.title}
                  aria-describedby={`layer-${item.id}-detail`}
                  className="sr-only"
                />
                <span className="flex items-center justify-between gap-2">
                  <span className="text-sm font-extrabold">{item.title}</span>
                  <Badge tone={itemDraft ? "warn" : "neutral"}>
                    {itemDraft
                      ? `Draft r${itemDraft.revision}`
                      : itemLayer?.present
                        ? "On disk"
                        : "Not created"}
                  </Badge>
                </span>
                <span
                  id={`layer-${item.id}-detail`}
                  className="mt-1 block text-xs text-[var(--muted-foreground)]"
                >
                  {item.note}
                </span>
              </label>
            );
          })}
        </div>
      </fieldset>

      <div className="grid gap-4 xl:grid-cols-[1fr_360px]">
        <Card>
          <CardHeader className="flex-row items-start justify-between gap-4">
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <Layers3 className="size-4 text-[var(--accent-strong)]" />
                <h2 className="text-sm font-extrabold capitalize">{scope} manifest</h2>
                <Badge tone={draft ? "warn" : "neutral"}>
                  {draft ? `draft r${draft.revision}` : "on disk"}
                </Badge>
                {editorDirty && <Badge tone="warn">Unsaved text</Badge>}
              </div>
              <p className="mt-1 max-w-xl truncate font-mono text-[11px] text-[var(--faint-foreground)]">
                {shortPath(layer?.path)}
              </p>
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => void runOperation({ type: "update-check", scope })}
              disabled={editorDirty || scopeBusy || busy === "operation:update-check"}
            >
              <UploadCloud className="size-3.5" />
              Find updates
            </Button>
          </CardHeader>
          <CardContent>
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="manifest-json" className="mb-2">
                Structured manifest JSON
              </Label>
              <span className="mb-2 text-[10px] text-[var(--faint-foreground)]">
                Source revision {draft?.sourceRevision.slice(0, 9) || layer?.revision.slice(0, 9) || "new"}
              </span>
            </div>
            <ManifestJSONEditor
              key={manifestFingerprint}
              manifest={manifest}
              scope={scope}
              moduleFallback={workspace.module}
              onSave={(next) => updateDraft(scope, next)}
              onDirtyChange={setEditorDirty}
              busy={scopeBusy}
            />
            <div className="mt-3 flex flex-wrap justify-between gap-2">
              <Button
                variant="secondary"
                onClick={() => setConfirmDiscard(true)}
                disabled={!draft || scopeBusy}
              >
                <RotateCcw className="size-4" />
                Discard draft
              </Button>
              <div className="flex gap-2">
                <Button
                  variant="accent"
                  onClick={() => void applyDraft(scope, runSettings)}
                  aria-describedby={editorDirty ? "apply-draft-help" : undefined}
                  disabled={
                    !draft ||
                    editorDirty ||
                    scopeBusy
                  }
                >
                  <UploadCloud className="size-4" />
                  Apply & sync
                </Button>
              </div>
            </div>
            {editorDirty && (
              <p
                id="apply-draft-help"
                className="mt-2 text-right text-xs font-semibold text-[var(--warn)]"
              >
                Save the editor changes before applying this draft.
              </p>
            )}
          </CardContent>
        </Card>

        <div className="space-y-4">
          <Card>
            <CardHeader>
              <div className="flex items-center gap-2">
                <FolderSymlink className="size-4 text-[var(--accent-strong)]" />
                <h2 className="text-sm font-extrabold">Local replacements</h2>
              </div>
              <p className="mt-1 text-xs leading-5 text-[var(--muted-foreground)]">
                Redirect a repository to a directory without downloading it.
              </p>
            </CardHeader>
            <CardContent>
              {manifest.replaces.length > 0 && (
                <div className="mb-4 space-y-2">
                  {manifest.replaces.map((replacement) => (
                    <div
                      key={replacement.repo}
                      className="flex items-center gap-2 rounded-lg bg-[var(--background)] p-2.5"
                    >
                      <div className="min-w-0 flex-1">
                        <p className="truncate font-mono text-[11px] font-bold">{replacement.repo}</p>
                        <p className="truncate font-mono text-[10px] text-[var(--faint-foreground)]">
                          → {replacement.localPath}
                        </p>
                      </div>
                      <Button
                        size="icon"
                        variant="ghost"
                        aria-label={`Remove replacement for ${replacement.repo}`}
                        disabled={editorDirty || scopeBusy}
                        onClick={() =>
                          void updateDraft(scope, (current) => ({
                            ...current,
                            replaces: current.replaces.filter(
                              (item) => item.repo !== replacement.repo,
                            ),
                          }))
                        }
                      >
                        <Trash2 className="size-3.5" />
                      </Button>
                    </div>
                  ))}
                </div>
              )}
              <form className="space-y-3" onSubmit={(event) => void saveReplacement(event)}>
                <div>
                  <Label htmlFor="replace-repo">Repository</Label>
                  <select
                    id="replace-repo"
                    value={repo}
                    onChange={(event) => {
                      setRepo(event.target.value);
                      setReplacementError(null);
                    }}
                    required
                    className="h-10 w-full rounded-lg border border-[var(--border)] bg-[var(--background)] px-3 text-sm outline-none focus:ring-2 focus:ring-[var(--ring-soft)]"
                  >
                    <option value="">Select a repository</option>
                    {replacementRepos.map((repository) => (
                      <option key={repository} value={repository}>
                        {repository}
                      </option>
                    ))}
                  </select>
                </div>
                <div>
                  <Label htmlFor="replace-path">Local directory</Label>
                  <Input
                    ref={replacementPathRef}
                    id="replace-path"
                    value={localPath}
                    onChange={(event) => {
                      setLocalPath(event.target.value);
                      setReplacementError(null);
                    }}
                    placeholder="../skills"
                    required
                  />
                </div>
                <Button
                  type="submit"
                  variant="secondary"
                  className="w-full"
                  disabled={editorDirty || scopeBusy || replacementRepos.length === 0}
                >
                  <Braces className="size-4" />
                  Add replacement
                </Button>
                {replacementError && (
                  <p role="alert" className="rounded-lg bg-[var(--danger-soft)] px-3 py-2 text-xs font-semibold text-[var(--danger)]">
                    {replacementError}
                  </p>
                )}
              </form>
            </CardContent>
          </Card>

          <Card className="border-[var(--accent-border)] bg-[var(--accent-soft)]">
            <CardContent className="p-4 text-xs leading-5 text-[var(--muted-foreground)]">
              <strong className="text-[var(--foreground)]">Safe by default.</strong> Draft edits never touch disk. Apply validates the layer and merged workspace before an atomic write.
            </CardContent>
          </Card>
        </div>
      </div>

      <ConfirmDialog
        open={confirmDiscard}
        onOpenChange={(open) => {
          setConfirmDiscard(open);
          if (!open) setDiscardingScope(null);
        }}
        title={`Discard the ${scope} draft?`}
        description="The in-memory edits for this layer will be lost. The manifest on disk is not changed."
        confirmLabel="Discard draft"
        danger
        onConfirm={confirmDraftDiscard}
      />
      <ConfirmDialog
        open={pendingScope !== null}
        onOpenChange={(open) => {
          if (!open) setPendingScope(null);
        }}
        title="Discard unsaved editor changes?"
        description={`Switching to the ${pendingScope ?? "other"} layer will discard the text you have not saved to the ${scope} draft. Saved drafts and manifests on disk are not changed.`}
        confirmLabel="Switch layer"
        danger
        onConfirm={() => {
          if (!pendingScope) return false;
          setEditorDirty(scope, false);
          setScope(pendingScope);
          setPendingScope(null);
          return true;
        }}
      />
    </section>
  );
}

function ManifestJSONEditor({
  manifest,
  scope,
  moduleFallback,
  onSave,
  onDirtyChange,
  busy,
}: {
  manifest: Manifest;
  scope: Scope;
  moduleFallback?: string;
  onSave: (manifest: Manifest) => Promise<unknown>;
  onDirtyChange: (scope: Scope, dirty: boolean) => void;
  busy: boolean;
}) {
  const initialRaw = `${JSON.stringify(manifest, null, 2)}\n`;
  const [raw, setRaw] = useState(initialRaw);
  const [rawError, setRawError] = useState<string | null>(null);

  useEffect(() => onDirtyChange(scope, false), [onDirtyChange, scope]);

  const save = async () => {
    try {
      const parsed = JSON.parse(raw) as Partial<Manifest>;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        throw new Error("Manifest must be a JSON object");
      }
      setRawError(null);
      const saved = await onSave(normalizeManifest(parsed, scope, moduleFallback));
      if (saved) onDirtyChange(scope, false);
    } catch (reason) {
      setRawError(reason instanceof Error ? reason.message : "Invalid JSON");
    }
  };

  return (
    <>
      <Textarea
        id="manifest-json"
        value={raw}
        onChange={(event) => {
          const nextRaw = event.target.value;
          setRaw(nextRaw);
          setRawError(null);
          onDirtyChange(scope, nextRaw !== initialRaw);
        }}
        spellCheck={false}
        className="min-h-[360px] font-mono text-xs leading-5"
        aria-describedby={rawError ? "manifest-error" : undefined}
        aria-invalid={rawError ? true : undefined}
        disabled={busy}
      />
      {rawError && (
        <p id="manifest-error" role="alert" className="mt-2 text-xs text-[var(--danger)]">
          {rawError}
        </p>
      )}
      <div className="mt-3 flex justify-end">
        <Button
          variant="secondary"
          onClick={() => void save()}
          disabled={busy || raw === initialRaw}
        >
          <Save className="size-4" />
          Save draft
        </Button>
      </div>
    </>
  );
}
