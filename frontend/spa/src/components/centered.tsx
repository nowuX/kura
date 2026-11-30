import type { ReactNode } from "react";

/** Content in the middle of the space its parent leaves. */
export function Centered({ children }: { children: ReactNode }) {
  return (
    <div className="mx-auto flex max-w-sm flex-1 flex-col items-center justify-center gap-4 text-center">
      {children}
    </div>
  );
}

/** A whole page, outside the shell. */
export function Page({ children }: { children: ReactNode }) {
  return <main className="flex min-h-dvh flex-col p-4">{children}</main>;
}
