"use client";

import { Switch as BaseSwitch } from "@base-ui/react/switch";

import { cn } from "@/lib/utils";

export function Switch({
  checked,
  onCheckedChange,
  disabled,
  className,
  "aria-label": ariaLabel,
}: {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  disabled?: boolean;
  className?: string;
  "aria-label": string;
}) {
  return (
    <BaseSwitch.Root
      checked={checked}
      onCheckedChange={onCheckedChange}
      disabled={disabled}
      aria-label={ariaLabel}
      className={cn(
        "relative inline-flex size-11 shrink-0 cursor-pointer rounded-full bg-transparent outline-none before:absolute before:left-0.5 before:top-2.5 before:h-6 before:w-10 before:rounded-full before:bg-[var(--border-strong)] before:transition-colors data-[checked]:before:bg-[var(--accent)] focus-visible:ring-2 focus-visible:ring-[var(--ring)] disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
    >
      <BaseSwitch.Thumb className="absolute left-1 top-3 block size-5 rounded-full bg-white shadow-sm transition-transform data-[checked]:translate-x-4" />
    </BaseSwitch.Root>
  );
}
