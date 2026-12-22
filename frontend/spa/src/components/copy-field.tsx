import { Check, Copy } from "lucide-react";
import { type ReactNode, type RefObject, useRef, useState } from "react";
import { copyField } from "@/lib/copy";
import { m } from "@/paraglide/messages";
import { Field } from "./field";
import { Button } from "./ui/button";

/** A value to copy, which can always be copied by hand too. */
export function CopyField({
  label,
  hint,
  value,
}: {
  label: string;
  hint?: ReactNode;
  value: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [isCopied, setIsCopied] = useState<boolean>();
  return (
    <div className="grid gap-1.5">
      <Field
        ref={input}
        label={label}
        hint={hint}
        value={value}
        readOnly
        autoComplete="off"
        spellCheck={false}
        className="font-mono"
        action={
          <CopyButton input={input} isCopied={isCopied} onCopy={setIsCopied} />
        }
      />
      <CopyStatus isCopied={isCopied} />
    </div>
  );
}

/** Copies what `input` holds, which must be shown as text. */
export function CopyButton({
  input,
  isCopied,
  onCopy,
}: {
  input: RefObject<HTMLInputElement | null>;
  /** Undefined until it is tried. */
  isCopied: boolean | undefined;
  onCopy: (isCopied: boolean) => void;
}) {
  return (
    <Button
      variant="outline"
      size="icon"
      aria-label={m.copy()}
      title={m.copy()}
      onClick={async () => {
        if (input.current) {
          onCopy(await copyField(input.current));
        }
      }}
    >
      {isCopied ? <Check aria-hidden /> : <Copy aria-hidden />}
    </Button>
  );
}

/** What came of a `CopyButton`. Always drawn, so it is read as it comes. */
export function CopyStatus({ isCopied }: { isCopied: boolean | undefined }) {
  return (
    <p role="status" className="min-h-5 text-sm">
      {isCopied !== undefined && (isCopied ? m.copied() : m.copy_manually())}
    </p>
  );
}
