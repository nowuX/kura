import { useQuery } from "@tanstack/react-query";
import { bucketsOptions } from "@/api/@tanstack/react-query.gen";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { Grid } from "./grid";

/** Every photo, newest first. */
export function Timeline() {
  const months = useQuery(bucketsOptions());
  if (months.isPending) {
    return <Loading />;
  }
  if (months.data === undefined) {
    return (
      <Centered>
        <ErrorNotice error={months.error} onRetry={() => months.refetch()} />
      </Centered>
    );
  }
  if (months.data.items.length === 0) {
    return (
      <Centered>
        <p className="text-muted-foreground">{m.no_photos()}</p>
      </Centered>
    );
  }
  return <Grid months={months.data.items} />;
}
