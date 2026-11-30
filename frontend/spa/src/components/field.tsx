import { type ComponentProps, type ReactNode, useId } from "react";
import { Input } from "./ui/input";

/** A labeled input, with the error `api` reported for it. */
export function Field({
  label,
  hint,
  error,
  action,
  ...input
}: ComponentProps<"input"> & {
  label: string;
  hint?: ReactNode;
  error?: string;
  /** A button beside the input. */
  action?: ReactNode;
}) {
  const id = useId();
  const described = [hint && `${id}-hint`, error && `${id}-error`];
  return (
    <div className="grid gap-1.5">
      <label htmlFor={id} className="text-sm font-medium">
        {label}
      </label>
      {hint && (
        <p id={`${id}-hint`} className="text-sm text-muted-foreground">
          {hint}
        </p>
      )}
      <div className="flex gap-1">
        <Input
          {...input}
          id={id}
          aria-invalid={error !== undefined}
          aria-describedby={described.filter(Boolean).join(" ") || undefined}
        />
        {action}
      </div>
      {error && (
        <p id={`${id}-error`} role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
    </div>
  );
}
