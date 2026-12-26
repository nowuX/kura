import { type ReactNode, type Ref, useId } from "react";
import type { AssetType } from "@/api/types.gen";
import { m } from "@/paraglide/messages";

export const TYPES: Record<AssetType, () => string> = {
  photo: m.photo,
  video: m.video,
};

/** A part of the jobs screen, with its title. */
export function Section({
  ref,
  title,
  action,
  children,
}: {
  /** To move the focus to it. */
  ref?: Ref<HTMLElement>;
  title: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <section
      ref={ref}
      tabIndex={ref ? -1 : undefined}
      aria-labelledby={id}
      className="text-sm outline-none"
    >
      <div className="flex min-h-9 items-center justify-between gap-4">
        <h2 id={id} className="font-medium text-base">
          {title}
        </h2>
        {action}
      </div>
      {children}
    </section>
  );
}

/** What a section says when it has nothing to list. */
export function Empty({ children }: { children: string }) {
  return <p className="text-muted-foreground">{children}</p>;
}
