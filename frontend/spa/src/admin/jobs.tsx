import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { useId, useRef, useState } from "react";
import {
  listJobsOptions,
  listJobsQueryKey,
  retryJobsMutation,
} from "@/api/@tanstack/react-query.gen";
import type {
  FailedJob,
  JobCounts,
  RetryRequest,
  Worker,
} from "@/api/types.gen";
import { ErrorNotice } from "@/components/error-notice";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { numberLabel } from "@/lib/numbers";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { History } from "./history-chart";
import { lastDays } from "./job-history";
import { Empty, Section, TYPES } from "./job-section";
import { LiveQueue } from "./live-queue";
import { ReprocessAll } from "./reprocess-all";

type View = "live" | "week";

const VIEWS: readonly { view: View; label: () => string }[] = [
  { view: "live", label: m.live },
  { view: "week", label: m.seven_days },
];

const REFRESH_MS: Record<View, number> = { live: 2_000, week: 5_000 };

/**
 * Whether the queue is moving, and what failed in it. File names and errors
 * only: the owner has no access to the photos of others.
 */
export function Jobs() {
  const [view, setView] = useState<View>("live");
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <ViewSwitch view={view} onChange={setView} />
        <ReprocessAll />
      </div>
      <Queue view={view} />
    </>
  );
}

function ViewSwitch({
  view,
  onChange,
}: {
  view: View;
  onChange: (view: View) => void;
}) {
  return (
    <fieldset
      aria-label={m.jobs_view()}
      className="flex gap-1 rounded-lg border p-1"
    >
      {VIEWS.map(({ view: id, label }) => (
        <button
          key={id}
          type="button"
          aria-pressed={id === view}
          className="rounded-md px-3 py-1 font-medium text-muted-foreground text-sm outline-none hover:text-foreground focus-visible:ring-3 focus-visible:ring-ring/50 aria-pressed:bg-muted aria-pressed:text-foreground"
          onClick={() => onChange(id)}
        >
          {label()}
        </button>
      ))}
    </fieldset>
  );
}

function Queue({ view }: { view: View }) {
  const jobs = useQuery({
    ...listJobsOptions(),
    // No event tells of them.
    staleTime: 0,
    // With nothing to show yet, the error stays until it is tried again.
    refetchInterval: ({ state }) =>
      state.data !== undefined && REFRESH_MS[view],
  });
  if (jobs.isPending) {
    return <Loading />;
  }
  if (jobs.data === undefined) {
    return <ErrorNotice error={jobs.error} onRetry={() => jobs.refetch()} />;
  }
  const { counts, workers, failed, history } = jobs.data;
  return (
    <div className="flex flex-col gap-8">
      {view === "live" ? (
        <LiveQueue jobs={jobs.data} />
      ) : (
        <div className="flex flex-col gap-4">
          <Section title={m.last_7_days()}>
            {/* Up to the last answer, so a new day comes with the next one. */}
            <History days={lastDays(history, jobs.dataUpdatedAt)} />
          </Section>
          <Counts counts={counts} />
        </div>
      )}
      <div className="grid gap-8 md:grid-cols-2">
        <Workers workers={workers} />
        <Failed jobs={failed} total={counts.failed} />
      </div>
    </div>
  );
}

/** How many jobs are in each state now, on one line when they fit. */
function Counts({ counts }: { counts: JobCounts }) {
  const id = useId();
  return (
    <section
      aria-labelledby={id}
      className="flex flex-wrap gap-x-6 gap-y-1 border-t pt-4 text-sm"
    >
      <h2 id={id} className="font-medium">
        {m.now()}
      </h2>
      <dl className="flex flex-wrap gap-x-6 gap-y-1">
        <Count label={m.jobs_queued()} count={counts.queued}>
          {m.jobs_interactive({
            count: numberLabel(counts.queued_interactive),
          })}
        </Count>
        <Count label={m.jobs_in_progress()} count={counts.leased} />
        <Count label={m.jobs_failed()} count={counts.failed} />
      </dl>
    </section>
  );
}

function Count({
  label,
  count,
  children,
}: {
  label: string;
  count: number;
  /** What part of them is worth telling. */
  children?: string;
}) {
  return (
    <div className="flex flex-wrap gap-x-2">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="font-medium tabular-nums">{numberLabel(count)}</dd>
      {children && (
        <dd className="text-muted-foreground tabular-nums">{children}</dd>
      )}
    </div>
  );
}

function Workers({ workers }: { workers: Worker[] }) {
  return (
    <Section title={m.workers()}>
      {workers.length === 0 ? (
        <p className="text-destructive">{m.no_workers()}</p>
      ) : (
        <ul className="divide-y">
          {workers.map(({ id, free_slots, leased }) => (
            <li key={id} className="py-2">
              <p className="wrap-anywhere">{id}</p>
              <p className="text-muted-foreground tabular-nums">
                {m.free_slots({ count: free_slots })}
                {" · "}
                {m.jobs_running({ count: leased })}
              </p>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function Failed({ jobs, total }: { jobs: FailedJob[]; total: number }) {
  const section = useRef<HTMLElement>(null);
  const takeFocus = () => section.current?.focus({ preventScroll: true });
  return (
    <Section
      ref={section}
      title={m.jobs_failed()}
      action={
        jobs.length > 0 && (
          <Retry body={{ all_failed: true }} takeFocus={takeFocus}>
            {m.retry_all()}
          </Retry>
        )
      }
    >
      {jobs.length === 0 ? (
        <Empty>{m.no_failed_jobs()}</Empty>
      ) : (
        <>
          {jobs.length < total && (
            <p className="text-muted-foreground">
              {m.latest_failed_jobs({
                shown: numberLabel(jobs.length),
                total: numberLabel(total),
              })}
            </p>
          )}
          <ul className="divide-y">
            {jobs.map((job) => (
              <FailedRow key={job.id} job={job} takeFocus={takeFocus} />
            ))}
          </ul>
        </>
      )}
    </Section>
  );
}

function FailedRow({
  job: { id, file_name, type, attempts, error },
  takeFocus,
}: {
  job: FailedJob;
  takeFocus: () => void;
}) {
  return (
    <li className="flex items-start justify-between gap-4 py-3">
      <div className="wrap-anywhere min-w-0">
        <p className="font-medium">{file_name}</p>
        <p className="text-muted-foreground">
          {TYPES[type]()}
          {" · "}
          {m.attempts({ count: attempts })}
        </p>
        {/* In the worker's words. */}
        <p lang="en" className="text-destructive">
          {error}
        </p>
      </div>
      <Retry
        body={{ ids: [id] }}
        label={m.retry_upload({ name: file_name })}
        takeFocus={takeFocus}
      >
        {m.retry()}
      </Retry>
    </li>
  );
}

/** Puts failed jobs back in the queue, where they leave the list. */
function Retry({
  body,
  label,
  takeFocus,
  children,
}: {
  body: RetryRequest;
  label?: string;
  /** Moves the focus to the list, since what had it goes away. */
  takeFocus: () => void;
  children: string;
}) {
  const queryClient = useQueryClient();
  const button = useRef<HTMLButtonElement>(null);
  const retry = useMutation({
    ...retryJobsMutation(),
    onSuccess: () => {
      // Disabled, it may have lost the focus already.
      const { activeElement, body } = document;
      if (activeElement === button.current || activeElement === body) {
        takeFocus();
      }
      // Waited for, so it is not sent again before it goes.
      return queryClient.invalidateQueries({ queryKey: listJobsQueryKey() });
    },
  });
  return (
    <div className="grid shrink-0 justify-items-end gap-1">
      <Button
        ref={button}
        variant="outline"
        aria-label={label}
        disabled={retry.isPending}
        onClick={() => retry.mutate({ body })}
      >
        <RotateCw aria-hidden />
        {children}
      </Button>
      {retry.isError && (
        <p role="alert" className="max-w-40 text-right text-destructive">
          {errorMessage(retry.error)}
        </p>
      )}
    </div>
  );
}
