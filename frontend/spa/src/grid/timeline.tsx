import { useQuery } from "@tanstack/react-query";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { Grid } from "./grid";
import { type GridView, monthsOptions } from "./month-query";

/** Every photo, newest first. */
export function Timeline() {
  return <ViewGrid view="timeline" empty={m.no_photos()} />;
}

/** The grid of a view, from its month list, or `empty` when it has none. */
export function ViewGrid({
  view,
  empty,
  retentionDays,
}: {
  view: GridView;
  empty: string;
  /** In the trash, each thumbnail shows the days it has left. */
  retentionDays?: number;
}) {
  const months = useQuery(monthsOptions(view));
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
        <p className="text-muted-foreground">{empty}</p>
      </Centered>
    );
  }
  return (
    <Grid
      key={view}
      view={view}
      months={months.data.items}
      retentionDays={retentionDays}
    />
  );
}
