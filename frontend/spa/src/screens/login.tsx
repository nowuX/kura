import { Centered, Page } from "@/components/centered";
import { m } from "@/paraglide/messages";

export function Login() {
  return (
    <Page>
      <Centered>
        <h1 className="text-lg font-medium">{m.login_title()}</h1>
      </Centered>
    </Page>
  );
}
