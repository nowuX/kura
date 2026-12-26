import type { ComponentProps } from "react";

/** A checkbox with its label. */
export function Checkbox({
  label,
  ...input
}: Omit<ComponentProps<"input">, "type"> & { label: string }) {
  return (
    <label className="flex w-fit items-center gap-2 text-sm">
      <input
        {...input}
        type="checkbox"
        className="size-4 shrink-0 accent-primary"
      />
      {label}
    </label>
  );
}
