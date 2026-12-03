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

/** A month, `YYYY-MM`: "September 2026". */
export function monthLabel(month: string): string {
  return format(`${month}-01T00:00:00Z`, { month: "long", year: "numeric" });
}

/** A capture date-time, to the minute. */
export function momentLabel(capturedAt: string): string {
  return format(`${capturedAt}Z`, { dateStyle: "long", timeStyle: "short" });
}

const formats = new Map<string, Intl.DateTimeFormat>();

function format(date: string, options: Intl.DateTimeFormatOptions): string {
  const locale = currentFormatLocale();
  const key = JSON.stringify([locale, options]);
  let formatter = formats.get(key);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, {
      ...options,
      timeZone: "UTC",
    });
    formats.set(key, formatter);
  }
  return formatter.format(new Date(date));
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
