import { Eye, EyeOff } from "lucide-react";
import { type ComponentProps, useRef, useState } from "react";
import { generatePassword } from "@/lib/password";
import { m } from "@/paraglide/messages";
import { CopyButton, CopyStatus } from "./copy-field";
import { Field } from "./field";
import { Button } from "./ui/button";

interface Props {
  label: string;
  name: string;
  error?: string;
}

/** A password being chosen, with a button that shows it. */
export function NewPasswordField(props: Props) {
  const [isShown, setIsShown] = useState(false);
  return (
    <PasswordInput
      {...props}
      type={isShown ? "text" : "password"}
      action={<ShowButton isShown={isShown} onChange={setIsShown} />}
    />
  );
}

/**
 * A password being chosen for someone else, to hand over: "Generate" fills a
 * random one, and while it shows it can be copied.
 */
export function HandedPasswordField(props: Props) {
  const input = useRef<HTMLInputElement>(null);
  const [isShown, setIsShown] = useState(false);
  const [isCopied, setIsCopied] = useState<boolean>();
  return (
    <div className="grid gap-1.5">
      <PasswordInput
        {...props}
        ref={input}
        type={isShown ? "text" : "password"}
        // What was copied is no longer what it holds.
        onChange={() => setIsCopied(undefined)}
        className={isShown ? "font-mono" : undefined}
        action={
          <>
            <ShowButton isShown={isShown} onChange={setIsShown} />
            {isShown && (
              <CopyButton
                input={input}
                isCopied={isCopied}
                onCopy={setIsCopied}
              />
            )}
          </>
        }
      />
      <div className="flex items-center gap-3">
        <Button
          variant="outline"
          onClick={() => {
            if (input.current) {
              input.current.value = generatePassword();
              setIsShown(true);
              setIsCopied(undefined);
            }
          }}
        >
          {m.generate()}
        </Button>
        <CopyStatus isCopied={isCopied} />
      </div>
    </div>
  );
}

function PasswordInput(props: ComponentProps<typeof Field>) {
  return (
    <Field
      autoComplete="new-password"
      autoCapitalize="none"
      spellCheck={false}
      required
      {...props}
    />
  );
}

function ShowButton({
  isShown,
  onChange,
}: {
  isShown: boolean;
  onChange: (isShown: boolean) => void;
}) {
  return (
    <Button
      variant="outline"
      size="icon"
      aria-label={isShown ? m.hide_password() : m.show_password()}
      onClick={() => onChange(!isShown)}
    >
      {isShown ? <EyeOff aria-hidden /> : <Eye aria-hidden />}
    </Button>
  );
}
