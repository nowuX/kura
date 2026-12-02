import { useMutation } from "@tanstack/react-query";
import { getRouteApi } from "@tanstack/react-router";
import { loginMutation } from "@/api/@tanstack/react-query.gen";
import { EntryPage } from "@/components/entry-page";
import { Field } from "@/components/field";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { nextAddress } from "@/session";
import { Failure } from "./failure";
import { Loading } from "./loading";

const route = getRouteApi("/login");

export function Login() {
  const { session } = route.useRouteContext();
  const { next } = route.useSearch();
  const login = useMutation({
    ...loginMutation(),
    onSuccess: () => session.start(nextAddress(next, location.origin)),
  });
  return (
    <EntryPage title={m.login_title()}>
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          const form = new FormData(event.currentTarget);
          login.mutate({
            body: {
              user: String(form.get("user")),
              password: String(form.get("password")),
              kind: "session",
            },
          });
        }}
      >
        <Field
          label={m.user_name()}
          name="user"
          autoComplete="username"
          autoCapitalize="none"
          spellCheck={false}
          required
        />
        <Field
          label={m.password()}
          name="password"
          type="password"
          autoComplete="current-password"
          required
        />
        {login.isError && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(login.error)}
          </p>
        )}
        <Button type="submit" disabled={login.isPending || login.isSuccess}>
          {m.sign_in()}
        </Button>
      </form>
      <p className="text-center text-sm text-muted-foreground">
        {m.forgot_password()}
      </p>
    </EntryPage>
  );
}

export function LoginLoading() {
  return (
    <EntryPage title={m.login_title()}>
      <Loading />
    </EntryPage>
  );
}

export function LoginFailure({ error }: { error: unknown }) {
  return (
    <EntryPage title={m.login_title()}>
      <Failure error={error} />
    </EntryPage>
  );
}
