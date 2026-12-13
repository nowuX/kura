import { errorMessage } from "@/errors/messages";

/** Says over a grid or the viewer why an action failed. */
export function ErrorPill({ error }: { error: unknown }) {
  return (
    <p className="rounded-full border bg-popover px-4 py-2 text-popover-foreground text-sm shadow-md">
      {errorMessage(error)}
    </p>
  );
}
