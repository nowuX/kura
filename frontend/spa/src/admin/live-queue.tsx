import { LoaderCircle } from "lucide-react";
import type { ReactNode } from "react";
import type { Jobs, LeasedJob, QueuedJob, Speed } from "@/api/types.gen";
import { durationLabel } from "@/grid/dates";
import { numberLabel, rateLabel, secondsLabel } from "@/lib/numbers";
import { m } from "@/paraglide/messages";
import { Empty, Section, TYPES } from "./job-section";

const NONE = "—";

/** What is being processed, what comes next, and how fast it goes. */
export function LiveQueue({
  jobs: { counts, leased, queued, speed },
}: {
  jobs: Jobs;
}) {
  const left = counts.leased + counts.queued;
  const more = counts.queued - queued.length;
  return (
    <div className="flex flex-col gap-4">
      <Section
        title={m.queue()}
        action={
          left > 0 && (
            <p className="text-muted-foreground tabular-nums">
              {m.files_left({ count: left, shown: numberLabel(left) })}
            </p>
          )
        }
      >
        {left === 0 ? (
          <Empty>{m.nothing_queued()}</Empty>
        ) : (
          <ul className="max-h-80 divide-y overflow-y-auto">
            {/* One list, so a job keeps its row when its turn comes. */}
            {leased.map((job) => (
              <InProgress key={job.id} job={job} />
            ))}
            {queued.map((job, index) => (
              <Queued key={job.id} job={job} place={index + 1} />
            ))}
          </ul>
        )}
        {more > 0 && (
          <p className="pt-2 text-muted-foreground tabular-nums">
            {m.more_queued({ count: numberLabel(more) })}
          </p>
        )}
      </Section>
      <SpeedNow speed={speed} />
    </div>
  );
}

function InProgress({ job: { file_name, running_ms } }: { job: LeasedJob }) {
  return (
    <Row
      mark={
        <>
          <LoaderCircle
            aria-hidden
            className="size-4 animate-spin text-chart-photos motion-reduce:animate-none"
          />
          <span className="sr-only">{m.jobs_in_progress()}</span>
        </>
      }
      name={file_name}
    >
      {timeLabel(running_ms)}
    </Row>
  );
}

function Queued({
  job: { file_name, type, retry_in_ms },
  place,
}: {
  job: QueuedJob;
  place: number;
}) {
  return (
    <Row mark={numberLabel(place)} name={file_name}>
      <span className="text-muted-foreground">
        {TYPES[type]()}
        {retry_in_ms != null &&
          ` · ${m.retry_in({ time: durationLabel(retry_in_ms) })}`}
      </span>
    </Row>
  );
}

function Row({
  mark,
  name,
  children,
}: {
  mark: ReactNode;
  name: string;
  children: ReactNode;
}) {
  return (
    <li className="flex items-center gap-3 py-2 tabular-nums">
      <span className="flex w-5 shrink-0 justify-end text-muted-foreground">
        {mark}
      </span>
      <span title={name} className="min-w-0 flex-1 truncate">
        {name}
      </span>
      <span className="shrink-0">{children}</span>
    </li>
  );
}

function SpeedNow({
  speed: { files_per_second, average_ms, photo_average_ms, video_average_ms },
}: {
  speed: Speed;
}) {
  return (
    <dl className="grid grid-cols-2 divide-x rounded-lg border text-sm">
      <Metric
        label={m.speed_last_minute()}
        value={files_per_second == null ? NONE : rateLabel(files_per_second)}
        unit={m.files_per_second()}
      />
      <Metric
        label={m.average_last_100()}
        value={average_ms == null ? NONE : timeLabel(average_ms)}
        unit={m.per_file()}
      >
        {/* Of one kind alone it is the same number. */}
        {photo_average_ms != null &&
          video_average_ms != null &&
          m.average_by_type({
            photo: timeLabel(photo_average_ms),
            video: timeLabel(video_average_ms),
          })}
      </Metric>
    </dl>
  );
}

function Metric({
  label,
  value,
  unit,
  children,
}: {
  label: string;
  value: string;
  unit: string;
  children?: ReactNode;
}) {
  return (
    <div className="flex min-w-0 flex-col p-4">
      <dt className="order-1 text-muted-foreground">{label}</dt>
      <dd className="font-medium">
        <span className="font-semibold text-2xl tabular-nums">{value}</span>{" "}
        {unit}
      </dd>
      {children && (
        <dd className="order-2 text-muted-foreground tabular-nums">
          {children}
        </dd>
      )}
    </div>
  );
}

/** In seconds while it is less than a minute: "1.2s", "1:05". */
function timeLabel(ms: number): string {
  return ms < 60_000 ? secondsLabel(ms / 1000) : durationLabel(ms);
}
