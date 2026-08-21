"use client";

import { Dialog } from "@base-ui/react/dialog";
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";

export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel = "Confirm",
  danger = false,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: string;
  confirmLabel?: string;
  danger?: boolean;
  onConfirm: () => unknown | Promise<unknown>;
}) {
  const [confirming, setConfirming] = useState(false);
  const [confirmationError, setConfirmationError] = useState<string | null>(null);
  const confirmingRef = useRef(false);
  const errorRef = useRef<HTMLParagraphElement>(null);

  useEffect(() => {
    if (!open) {
      confirmingRef.current = false;
      setConfirming(false);
      setConfirmationError(null);
    }
  }, [open]);

  useEffect(() => {
    if (confirmationError) errorRef.current?.focus();
  }, [confirmationError]);

  const confirm = async () => {
    if (confirmingRef.current) return;
    confirmingRef.current = true;
    setConfirming(true);
    setConfirmationError(null);
    try {
      const result = await onConfirm();
      if (result !== false && result !== null) onOpenChange(false);
    } catch (reason) {
      setConfirmationError(reason instanceof Error ? reason.message : "The action could not be completed");
    } finally {
      confirmingRef.current = false;
      setConfirming(false);
    }
  };

  return (
    <Dialog.Root
      open={open}
      onOpenChange={(nextOpen) => {
        if (!confirming) onOpenChange(nextOpen);
      }}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-40 bg-slate-950/35 backdrop-blur-[2px] transition-opacity data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
        <Dialog.Viewport className="fixed inset-0 z-50 grid place-items-center p-4">
          <Dialog.Popup className="relative w-full max-w-md rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-6 text-[var(--foreground)] shadow-2xl outline-none transition-all data-[ending-style]:scale-95 data-[ending-style]:opacity-0 data-[starting-style]:scale-95 data-[starting-style]:opacity-0">
            <Dialog.Title className="pr-8 text-lg font-extrabold tracking-tight">
              {title}
            </Dialog.Title>
            <Dialog.Description className="mt-2 text-sm leading-6 text-[var(--muted-foreground)]">
              {description}
            </Dialog.Description>
            <Dialog.Close
              aria-label="Close"
              disabled={confirming}
              className="absolute right-4 top-4 grid size-8 place-items-center rounded-lg text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)]"
            >
              <X className="size-4" />
            </Dialog.Close>
            {confirmationError && (
              <p
                ref={errorRef}
                role="alert"
                tabIndex={-1}
                className="mt-4 rounded-lg bg-[var(--danger-soft)] px-3 py-2 text-sm font-semibold text-[var(--danger)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--ring)]"
              >
                {confirmationError}
              </p>
            )}
            <div className="mt-6 flex justify-end gap-2">
              <Dialog.Close
                disabled={confirming}
                className="inline-flex h-9 items-center justify-center rounded-lg border border-[var(--border)] px-3.5 text-sm font-semibold hover:bg-[var(--surface-hover)]"
              >
                Cancel
              </Dialog.Close>
              <Button
                variant={danger ? "danger" : "accent"}
                disabled={confirming}
                aria-busy={confirming}
                onClick={() => void confirm()}
              >
                {confirming ? "Working…" : confirmLabel}
              </Button>
            </div>
          </Dialog.Popup>
        </Dialog.Viewport>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
