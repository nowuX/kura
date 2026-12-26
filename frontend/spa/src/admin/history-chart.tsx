import { type KeyboardEvent, useState } from "react";
import { monthDayLabel } from "@/grid/dates";
import { compactLabel, numberLabel, shareLabel } from "@/lib/numbers";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import {
  axisMarks,
  type Ended,
  type HistoryDay,
  linePath,
  total,
} from "./job-history";

interface Series {
  count: keyof Ended;
  label: () => string;
  /** The color of its line, its area and its mark, through `currentColor`. */
  color: string;
}

const PHOTOS = {
  count: "photos",
  label: m.photos,
  color: "text-chart-photos",
} as const;
const VIDEOS = {
  count: "videos",
  label: m.videos,
  color: "text-chart-videos",
} as const;
const FAILED = {
  count: "failed",
  label: m.jobs_failed,
  color: "text-chart-failed",
} as const;
const SERIES: readonly Series[] = [PHOTOS, VIDEOS, FAILED];

/** What was processed and what failed in `days`: the totals and the chart. */
export function History({ days }: { days: HistoryDay[] }) {
  const { photos, videos, failed } = total(days);
  const processed = photos + videos;
  if (processed + failed === 0) {
    return <p className="text-muted-foreground">{m.nothing_processed()}</p>;
  }
  return (
    <div className="flex flex-col gap-6 sm:flex-row sm:gap-8">
      <div className="sm:w-52 sm:shrink-0">
        <p className="font-semibold text-3xl tabular-nums">
          {numberLabel(processed)}
        </p>
        <p className="text-muted-foreground">{m.processed_total()}</p>
        <dl className="mt-4 grid gap-3">
          <Total series={PHOTOS} count={photos} of={processed} />
          <Total series={VIDEOS} count={videos} of={processed} />
          <Total series={FAILED} count={failed} />
        </dl>
      </div>
      <Chart days={days} />
    </div>
  );
}

function Total({
  series: { label, color },
  count,
  of,
}: {
  series: Series;
  count: number;
  /** The whole it is a part of. */
  of?: number;
}) {
  return (
    <div className="flex flex-wrap items-center gap-x-2">
      <dt className="flex items-center gap-2">
        <span
          aria-hidden
          className={cn("size-2.5 rounded-full bg-current", color)}
        />
        {label()}
      </dt>
      <dd className="ml-auto font-medium tabular-nums">{numberLabel(count)}</dd>
      {of !== undefined && of > 0 && (
        <dd className="w-full pl-4.5 text-muted-foreground text-xs">
          {m.share_of_processed({ share: shareLabel(count / of) })}
        </dd>
      )}
    </div>
  );
}

/**
 * An area for each series, a day apart. The box is stretched to the width
 * there is, so everything in it is placed in percentages.
 */
function Chart({ days }: { days: HistoryDay[] }) {
  // The day whose numbers show.
  const [shown, setShown] = useState<number>();
  const last = days.length - 1;
  const marks = axisMarks(
    Math.max(...days.flatMap((day) => SERIES.map(({ count }) => day[count]))),
  );
  const top = marks.at(-1) ?? 1;
  const left = (index: number) => `${(index / last) * 100}%`;
  const height = (count: number) => `${(count / top) * 100}%`;
  const current = days[shown ?? last];
  const day = shown === undefined ? undefined : days[shown];

  const onKeyDown = (event: KeyboardEvent) => {
    const from = shown ?? last;
    const to = {
      ArrowLeft: Math.max(from - 1, 0),
      ArrowDown: Math.max(from - 1, 0),
      ArrowRight: Math.min(from + 1, last),
      ArrowUp: Math.min(from + 1, last),
      Home: 0,
      End: last,
    }[event.key];
    if (to !== undefined) {
      event.preventDefault();
      setShown(to);
    }
  };
  /** Shows the closest day to where it is pointed at. */
  const point = (box: HTMLElement, x: number) => {
    const { left, width } = box.getBoundingClientRect();
    const index = Math.round(((x - left) / width) * last);
    setShown(Math.min(Math.max(index, 0), last));
  };

  return (
    <div className="min-w-0 flex-1">
      <h3 className="font-medium">{m.processed_by_day()}</h3>
      <div className="mt-3 flex pr-2 text-muted-foreground text-xs">
        <div aria-hidden className="relative w-10 shrink-0">
          {marks.map((mark) => (
            <span
              key={mark}
              className="absolute right-2 translate-y-1/2 whitespace-nowrap leading-none"
              style={{ bottom: height(mark) }}
            >
              {compactLabel(mark)}
            </span>
          ))}
        </div>
        <div
          role="slider"
          tabIndex={0}
          aria-label={m.processed_by_day()}
          aria-valuemin={0}
          aria-valuemax={last}
          aria-valuenow={shown ?? last}
          aria-valuetext={
            current &&
            m.day_counts({
              day: monthDayLabel(current.day),
              photos: numberLabel(current.photos),
              videos: numberLabel(current.videos),
              failed: numberLabel(current.failed),
            })
          }
          className="relative h-48 flex-1 touch-pan-y rounded-sm outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
          onKeyDown={onKeyDown}
          onFocus={() => setShown((shown) => shown ?? last)}
          onBlur={() => setShown(undefined)}
          onPointerDown={(event) => point(event.currentTarget, event.clientX)}
          onPointerMove={(event) => point(event.currentTarget, event.clientX)}
          onPointerLeave={(event) => {
            // A finger always leaves; its day stays until the focus goes.
            if (event.pointerType === "mouse") {
              setShown(undefined);
            }
          }}
        >
          {marks.map((mark) => (
            <span
              key={mark}
              className="absolute inset-x-0 border-t"
              style={{ bottom: height(mark) }}
            />
          ))}
          <svg
            aria-hidden="true"
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            className="absolute inset-0 size-full overflow-visible"
          >
            {SERIES.map(({ count, color }) => {
              const line = linePath(
                days.map((day) => day[count]),
                top,
              );
              return (
                <g key={count} className={color}>
                  <path
                    d={`${line}V100H0Z`}
                    fill="currentColor"
                    fillOpacity={0.13}
                  />
                  <path
                    d={line}
                    fill="none"
                    stroke="currentColor"
                    strokeWidth={2}
                    vectorEffect="non-scaling-stroke"
                  />
                </g>
              );
            })}
          </svg>
          {shown !== undefined && day && (
            <div aria-hidden className="pointer-events-none">
              <span
                className="absolute inset-y-0 border-muted-foreground border-l"
                style={{ left: left(shown) }}
              />
              {SERIES.map(({ count, color }) => (
                <span
                  key={count}
                  className={cn(
                    "absolute size-2.5 -translate-x-1/2 translate-y-1/2 rounded-full bg-current ring-2 ring-background",
                    color,
                  )}
                  style={{ left: left(shown), bottom: height(day[count]) }}
                />
              ))}
              <DayCounts day={day} left={left(shown)} isLeft={shown < 3} />
            </div>
          )}
        </div>
      </div>
      <div
        aria-hidden
        className="mt-2 mr-2 ml-10 flex justify-between text-muted-foreground text-xs"
      >
        {[days[0], days[last / 2], days[last]].map(
          (day) => day && <span key={day.day}>{monthDayLabel(day.day)}</span>,
        )}
      </div>
      <DayTable days={days} />
    </div>
  );
}

/** The numbers of a day, beside its line, on the side with more room. */
function DayCounts({
  day,
  left,
  isLeft,
}: {
  day: HistoryDay;
  left: string;
  isLeft: boolean;
}) {
  return (
    <div
      className={cn(
        "absolute top-2 z-10 grid gap-1 whitespace-nowrap rounded-lg border bg-popover px-2.5 py-2 text-popover-foreground shadow-md",
        isLeft ? "ml-3" : "-ml-3 -translate-x-full",
      )}
      style={{ left }}
    >
      <p className="text-muted-foreground">{monthDayLabel(day.day)}</p>
      {SERIES.map(({ count, label, color }) => (
        <p key={count} className="flex items-center gap-2">
          <span className={cn("h-0.5 w-3 bg-current", color)} />
          {label()}
          <span className="ml-auto pl-2 font-medium tabular-nums">
            {numberLabel(day[count])}
          </span>
        </p>
      ))}
    </div>
  );
}

/** The same numbers for screen readers. */
function DayTable({ days }: { days: HistoryDay[] }) {
  return (
    <div className="sr-only">
      <table>
        <caption>{m.processed_by_day()}</caption>
        <thead>
          <tr>
            <th scope="col">{m.day()}</th>
            {SERIES.map(({ count, label }) => (
              <th key={count} scope="col">
                {label()}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {days.map((day) => (
            <tr key={day.day}>
              <th scope="row">{monthDayLabel(day.day)}</th>
              {SERIES.map(({ count }) => (
                <td key={count}>{numberLabel(day[count])}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
