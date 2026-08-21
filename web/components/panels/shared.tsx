import type { ReactNode } from "react";

import { CircleSlash2 } from "lucide-react";

export function PanelHeading({
  id,
  eyebrow,
  title,
  description,
  action,
}: {
  id?: string;
  eyebrow: string;
  title: string;
  description: string;
  action?: ReactNode;
}) {
  const headingId =
    id ??
    `${title
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/(^-|-$)/g, "")}-title`;

  return (
    <div className="mb-5 flex flex-col justify-between gap-4 sm:flex-row sm:items-end">
      <div>
        <p className="mb-1 text-[11px] font-extrabold uppercase tracking-[0.18em] text-[var(--accent-strong)]">
          {eyebrow}
        </p>
        <h1 id={headingId} tabIndex={-1} className="text-2xl font-black tracking-[-0.035em] outline-none sm:text-3xl">
          {title}
        </h1>
        <p className="mt-1.5 max-w-2xl text-sm leading-6 text-[var(--muted-foreground)]">
          {description}
        </p>
      </div>
      {action}
    </div>
  );
}

export function EmptyState({ children }: { children: ReactNode }) {
  return (
    <div className="grid min-h-32 place-items-center rounded-xl border border-dashed border-[var(--border-strong)] px-6 text-center text-sm text-[var(--muted-foreground)]">
      <div>
        <CircleSlash2 className="mx-auto mb-2 size-5 opacity-50" />
        {children}
      </div>
    </div>
  );
}
