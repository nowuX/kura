import { LoaderCircle } from "lucide-react";
import { Centered, Page } from "@/components/centered";
import { m } from "@/paraglide/messages";

export function Loading() {
  return (
    <Centered>
      <p
        role="status"
        className="flex items-center gap-2 text-muted-foreground"
      >
        <LoaderCircle
          aria-hidden
          className="size-5 animate-spin motion-reduce:animate-none"
        />
        {m.loading()}
      </p>
    </Centered>
  );
}

export function LoadingPage() {
  return (
    <Page>
      <Loading />
    </Page>
  );
}
