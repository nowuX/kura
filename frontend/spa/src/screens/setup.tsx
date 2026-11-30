import { Centered, Page } from "@/components/centered";
import { m } from "@/paraglide/messages";

export function Setup() {
  return (
    <Page>
      <Centered>
        <h1 className="text-lg font-medium">{m.setup_title()}</h1>
      </Centered>
    </Page>
  );
}
