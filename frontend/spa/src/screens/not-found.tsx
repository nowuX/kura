import { Link } from "@tanstack/react-router";
import { Centered, Page } from "@/components/centered";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";

/** Also what a route shows for something the user cannot see. */
export function NotFound() {
  return (
    <Centered>
      <h1 className="text-lg font-medium">{m.not_found_title()}</h1>
      <p className="text-muted-foreground">{m.not_found_detail()}</p>
      <Button asChild variant="outline">
        <Link to="/">{m.go_to_photos()}</Link>
      </Button>
    </Centered>
  );
}

export function NotFoundPage() {
  return (
    <Page>
      <NotFound />
    </Page>
  );
}
