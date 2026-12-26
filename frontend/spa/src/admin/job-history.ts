import type { HistoryHour } from "@/api/types.gen";
import { localDay } from "@/grid/dates";

const DAYS = 7;
/** How many parts the vertical axis has at most. */
const PARTS = 4;

/** What ended in a day, or in several. */
export interface Ended {
  photos: number;
  videos: number;
  failed: number;
}

/** What ended in a local day, `YYYY-MM-DD`. */
export interface HistoryDay extends Ended {
  day: string;
}

/**
 * The last 7 local days up to `now`, oldest first, with what ended in the
 * hours that start in each.
 */
export function lastDays(
  history: readonly HistoryHour[],
  now: number,
): HistoryDay[] {
  const today = new Date(now);
  const days = Array.from({ length: DAYS }, (_, index) => ({
    // By the calendar: not every day has 24 hours.
    day: localDay(
      new Date(
        today.getFullYear(),
        today.getMonth(),
        today.getDate() - (DAYS - 1 - index),
      ),
    ),
    photos: 0,
    videos: 0,
    failed: 0,
  }));
  const byDay = new Map(days.map((day) => [day.day, day]));
  for (const { hour, photos, videos, failed } of history) {
    const day = byDay.get(localDay(hour));
    if (day) {
      day.photos += photos;
      day.videos += videos;
      day.failed += failed;
    }
  }
  return days;
}

export function total(days: readonly Ended[]): Ended {
  const sum = (count: keyof Ended) =>
    days.reduce((sum, day) => sum + day[count], 0);
  return {
    photos: sum("photos"),
    videos: sum("videos"),
    failed: sum("failed"),
  };
}

/** The marks of an axis from 0 to `max` or a little more, on round numbers. */
export function axisMarks(max: number): number[] {
  const least = Math.max(max, 1) / PARTS;
  const power = 10 ** Math.floor(Math.log10(least));
  const round = [1, 2, 5, 10].find((step) => step * power >= least) ?? 10;
  // Jobs are whole.
  const step = Math.max(round * power, 1);
  const parts = Math.ceil(Math.max(max, 1) / step);
  return Array.from({ length: parts + 1 }, (_, index) => index * step);
}

/**
 * A smooth line through `values`, evenly spaced in a box of 100 by 100 whose
 * top is `top`. It never goes past the values it joins, so nothing seems to
 * fall below 0 (monotone cubic interpolation).
 */
export function linePath(values: readonly number[], top: number): string {
  const width = 100 / (values.length - 1);
  const points = values.map((value, index) => ({
    x: index * width,
    y: 100 - (value / top) * 100,
  }));
  const rises = points.slice(1).map((point, index) => {
    const before = points[index];
    return before ? point.y - before.y : 0;
  });
  // Flat at the ends and where it turns.
  const slopes = points.map((_, index) => {
    const before = rises[index - 1] ?? 0;
    const after = rises[index] ?? 0;
    return before * after > 0 ? (2 * before * after) / (before + after) : 0;
  });
  return points
    .map(({ x, y }, index) => {
      const before = points[index - 1];
      if (!before) {
        return `M${x},${y}`;
      }
      const leave = before.y + (slopes[index - 1] ?? 0) / 3;
      const arrive = y - (slopes[index] ?? 0) / 3;
      const third = width / 3;
      return `C${before.x + third},${leave} ${x - third},${arrive} ${x},${y}`;
    })
    .join("");
}
