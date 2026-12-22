import { useMutation } from "@tanstack/react-query";
import { getRouteApi, useNavigate } from "@tanstack/react-router";
import { createOwnerMutation } from "@/api/@tanstack/react-query.gen";
import { EntryPage } from "@/components/entry-page";
import { Field } from "@/components/field";
import { NewPasswordField } from "@/components/new-password-field";
import { Button } from "@/components/ui/button";
import { ApiError } from "@/errors/api-error";
import { errorMessage, fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { Failure } from "./failure";
import { Loading } from "./loading";

const LOG_COMMAND = "docker compose logs api";
const FIELDS = ["code", "name", "password"] as const;

const route = getRouteApi("/setup");

export function Setup() {
  const { session } = route.useRouteContext();
  const navigate = useNavigate();
  const setup = useMutation({
    ...createOwnerMutation(),
    onSuccess: () => session.start("/"),
    onError: (error: unknown) => {
      // Someone else created the owner meanwhile.
      if (error instanceof ApiError && error.status === 404) {
        navigate({ to: "/login", replace: true });
      }
    },
  });
  const errors = fieldErrors(setup.error);
  const hasFieldError = FIELDS.some((field) => errors[field] !== undefined);
  return (
    <EntryPage title={m.setup_title()}>
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          const form = new FormData(event.currentTarget);
          setup.mutate({
            body: {
              code: String(form.get("code")),
              name: String(form.get("name")),
              password: String(form.get("password")),
            },
          });
        }}
      >
        <Field
          label={m.setup_code()}
          hint={
            <>
              {m.setup_code_hint()} <code>{LOG_COMMAND}</code>
            </>
          }
          error={errors.code}
          name="code"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          required
        />
        <Field
          label={m.user_name()}
          error={errors.name}
          name="name"
          autoComplete="username"
          autoCapitalize="none"
          spellCheck={false}
          required
        />
        <NewPasswordField
          label={m.password()}
          name="password"
          error={errors.password}
        />
        {setup.isError && !hasFieldError && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(setup.error)}
          </p>
        )}
        <Button type="submit" disabled={setup.isPending || setup.isSuccess}>
          {m.create_account()}
        </Button>
      </form>
    </EntryPage>
  );
}

/** What `api` reported for each field of the form. */
function fieldErrors(
  error: unknown,
): Partial<Record<(typeof FIELDS)[number], string>> {
  return Object.fromEntries(
    FIELDS.flatMap((field) => {
      const message = fieldMessage(error, field);
      return message === undefined ? [] : [[field, message]];
    }),
  );
}

export function SetupLoading() {
  return (
    <EntryPage title={m.setup_title()}>
      <Loading />
    </EntryPage>
  );
}

export function SetupFailure({ error }: { error: unknown }) {
  return (
    <EntryPage title={m.setup_title()}>
      <Failure error={error} />
    </EntryPage>
  );
}
