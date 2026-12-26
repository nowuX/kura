import {
  useMutation,
  useQueryClient,
  useSuspenseQuery,
} from "@tanstack/react-query";
import { type ReactNode, useId } from "react";
import {
  changePasswordMutation,
  listTokensQueryKey,
  meOptions,
} from "@/api/@tanstack/react-query.gen";
import { Badge } from "@/components/badge";
import { Checkbox } from "@/components/checkbox";
import { CurrentPasswordField } from "@/components/current-password-field";
import { LanguageSelector } from "@/components/language-selector";
import { NewPasswordField } from "@/components/new-password-field";
import { SourceLink } from "@/components/source-link";
import { ThemeSelector } from "@/components/theme-selector";
import { Button } from "@/components/ui/button";
import { fieldMessage, reauthenticationMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { Devices, useTokens } from "./devices";

/** The user's own account (design/frontend-screens.md). */
export function Account() {
  const { data: me } = useSuspenseQuery(meOptions());
  return (
    <div className="mx-auto flex w-full max-w-xl flex-1 flex-col gap-8">
      <div className="flex items-center gap-2">
        <h1 className="wrap-anywhere min-w-0 font-medium text-lg">{me.name}</h1>
        {me.is_owner && <Badge>{m.owner()}</Badge>}
      </div>
      <Section title={m.password()}>
        <PasswordForm />
      </Section>
      <Section title={m.preferences()} note={m.preferences_note()}>
        <PreferenceRow label={m.language()}>
          <LanguageSelector />
        </PreferenceRow>
        <PreferenceRow label={m.theme()}>
          <ThemeSelector />
        </PreferenceRow>
      </Section>
      <Section title={m.devices()}>
        <Devices />
      </Section>
      <footer className="mt-auto text-center text-muted-foreground text-sm">
        <SourceLink />
      </footer>
    </div>
  );
}

function Section({
  title,
  note,
  children,
}: {
  title: string;
  note?: string;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="flex flex-col gap-4">
      <div>
        <h2 id={id} className="font-medium">
          {title}
        </h2>
        {note && <p className="text-muted-foreground text-sm">{note}</p>}
      </div>
      {children}
    </section>
  );
}

function PreferenceRow({
  label,
  children,
}: {
  label: string;
  /** The selector, which names itself. */
  children: ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-4 text-sm">
      <span aria-hidden>{label}</span>
      {children}
    </div>
  );
}

/** Changes the password, which ends every other session. */
function PasswordForm() {
  const queryClient = useQueryClient();
  const change = useMutation({
    ...changePasswordMutation(),
    // The passwords are not kept once they are no longer shown.
    gcTime: 0,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listTokensQueryKey() });
    },
  });
  const currentError = fieldMessage(change.error, "current_password");
  const newError = fieldMessage(change.error, "new");
  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        const element = event.currentTarget;
        const form = new FormData(element);
        change.mutate(
          {
            body: {
              current_password: String(form.get("current_password")),
              new: String(form.get("new")),
              revoke_keys: form.has("revoke_keys"),
            },
          },
          { onSuccess: () => element.reset() },
        );
      }}
    >
      <CurrentPasswordField error={currentError} />
      <NewPasswordField label={m.new_password()} name="new" error={newError} />
      <RevokeKeys />
      <p className="text-muted-foreground text-sm">{m.password_note()}</p>
      {change.isError &&
        currentError === undefined &&
        newError === undefined && (
          <p role="alert" className="text-destructive text-sm">
            {reauthenticationMessage(change.error)}
          </p>
        )}
      <div className="flex items-center gap-3">
        <Button type="submit" disabled={change.isPending}>
          {m.change_password()}
        </Button>
        {/* Kept, so it is read as it comes. */}
        <p role="status" className="text-sm">
          {change.isSuccess && m.password_changed()}
        </p>
      </div>
    </form>
  );
}

/** Whether the change also revokes the API keys, and how many there are. */
function RevokeKeys() {
  // Without them there is no count: the list below says why.
  const tokens = useTokens();
  const hint = useId();
  const count = tokens.data?.items.filter(
    ({ kind }) => kind === "api_key",
  ).length;
  return (
    <div className="grid gap-1 text-sm">
      <Checkbox
        label={m.revoke_keys()}
        name="revoke_keys"
        aria-describedby={hint}
      />
      {/* Its line is kept, so the page does not move when the count comes. */}
      <p id={hint} className="min-h-5 pl-6 text-muted-foreground">
        {count !== undefined && m.key_count({ count })}
      </p>
    </div>
  );
}
