import type { ReactNode } from "react";

/** A short mark beside a name. */
export function Badge({ children }: { children: ReactNode }) {
  return (
    <span className="shrink-0 rounded-full border px-2 py-0.5 text-muted-foreground text-xs">
      {children}
    </span>
  );
}
