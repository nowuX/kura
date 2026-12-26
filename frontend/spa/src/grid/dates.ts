import { currentFormatLocale } from "@/preferences/language";

// Capture dates are local date-times with no zone, so they are read and
// written in one zone, UTC, whatever the browser's.

/** The header of a day, `YYYY-MM-DD`: "Tue, Sep 22", with the year in past ones. */
export function dayLabel(day: string): string {
  const isThisYear = day.startsWith(`${new Date().getFullYear()}-`);
  return format(`${day}T00:00:00Z`, {
    weekday: "short",
    month: "short",
    day: "numeric",
    ...(isThisYear ? {} : { year: "numeric" }),
  });
}

/** A day, `YYYY-MM-DD`, without its weekday: "Nov 12", with the year in past ones. */
export function shortDayLabel(day: string): string {
  const isThisYear = day.startsWith(`${new Date().getFullYear()}-`);
  return format(`${day}T00:00:00Z`, {
    month: "short",
    day: "numeric",
    ...(isThisYear ? {} : { year: "numeric" }),
  });
}

/** A day, `YYYY-MM-DD`, always without its year: "Nov 12". */
export function monthDayLabel(day: string): string {
  return format(`${day}T00:00:00Z`, { month: "short", day: "numeric" });
}

/**
 * The days of two capture date-times, as one range: "Jun 3 – Jul 9, 2024", or
 * a single day when both fall on it.
 */
export function dayRangeLabel(first: string, last: string): string {
  const day = (capturedAt: string) =>
    new Date(`${capturedAt.slice(0, 10)}T00:00:00Z`);
  return formatter({
    month: "short",
    day: "numeric",
    year: "numeric",
  }).formatRange(day(first), day(last));
}

/** The browser's local day of an instant, `YYYY-MM-DD`. */
export function localDay(instant: string | number | Date): string {
  const date = new Date(instant);
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${date.getFullYear()}-${month}-${day}`;
}

/** A month, `YYYY-MM`: "September 2026". */
export function monthLabel(month: string): string {
  return format(`${month}-01T00:00:00Z`, { month: "long", year: "numeric" });
}

/** A capture date-time, to the minute. */
export function momentLabel(capturedAt: string): string {
  return format(`${capturedAt}Z`, { dateStyle: "long", timeStyle: "short" });
}

/**
 * When a session or a user was last used, in the browser's own zone. `api`
 * writes it at most once an hour, so it is only told to the hour.
 */
export function lastUseLabel(instant: string): string {
  const date = new Date(instant);
  date.setMinutes(0);
  return formatter({
    dateStyle: "medium",
    timeStyle: "short",
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  }).format(date);
}

const formats = new Map<string, Intl.DateTimeFormat>();

function format(date: string, options: Intl.DateTimeFormatOptions): string {
  return formatter(options).format(new Date(date));
}

/** A formatter in the UI language, in UTC unless told, kept for the next time. */
function formatter(options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const locale = currentFormatLocale();
  const key = JSON.stringify([locale, options]);
  let formatter = formats.get(key);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, {
      timeZone: "UTC",
      ...options,
    });
    formats.set(key, formatter);
  }
  return formatter;
}

/** A video's duration in milliseconds: "0:07", "12:34", "1:02:03". */
export function durationLabel(duration: number): string {
  const total = Math.round(duration / 1000);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor(total / 60) % 60;
  const seconds = String(total % 60).padStart(2, "0");
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}`
    : `${minutes}:${seconds}`;
}
