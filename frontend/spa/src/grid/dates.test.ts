import { afterEach, beforeEach, expect, test, vi } from "vitest";
import {
  dayLabel,
  dayRangeLabel,
  durationLabel,
  lastUseLabel,
  momentLabel,
  monthLabel,
} from "./dates";

const locale = vi.hoisted(() => ({ current: "en" }));
vi.mock("@/preferences/language", () => ({
  currentFormatLocale: () => locale.current,
}));

beforeEach(() => {
  vi.useFakeTimers({ now: new Date(2026, 8, 30, 12) });
  // Dates are written as they were taken, far from this zone.
  vi.stubEnv("TZ", "Pacific/Kiritimati");
  locale.current = "en-US";
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
});

test("a day has its year only when it is not this one", () => {
  expect(dayLabel("2026-09-22")).toBe("Tue, Sep 22");
  expect(dayLabel("2025-12-31")).toBe("Wed, Dec 31, 2025");
});

test("dates follow the language", () => {
  locale.current = "es";
  expect(dayLabel("2026-09-22")).toBe("mar, 22 sept");
  expect(monthLabel("2026-09")).toBe("septiembre de 2026");
  locale.current = "en-GB";
  expect(dayLabel("2026-09-22")).toBe("Tue 22 Sept");
});

test("a month and a moment", () => {
  expect(monthLabel("2026-01")).toBe("January 2026");
  expect(momentLabel("2026-09-22T23:59:30.123")).toMatch(
    /^September 22, 2026 at 11:59\sPM$/,
  );
});

test("dates of any supported year", () => {
  expect(monthLabel("1826-01")).toBe("January 1826");
  expect(dayLabel("0001-01-01")).toContain("Jan 1");
});

test("a duration, to the second", () => {
  expect(durationLabel(0)).toBe("0:00");
  expect(durationLabel(7400)).toBe("0:07");
  expect(durationLabel(59_600)).toBe("1:00");
  expect(durationLabel(754_000)).toBe("12:34");
  expect(durationLabel(3_723_000)).toBe("1:02:03");
});

test("a range of capture days, one day when both fall on it", () => {
  // The spaces around the dash are thin.
  const range = (first: string, last: string) =>
    dayRangeLabel(first, last).replaceAll("\u2009", " ");
  expect(range("2024-06-03T08:00:00.000", "2024-07-09T23:59:59.999")).toBe(
    "Jun 3 – Jul 9, 2024",
  );
  expect(range("2024-06-03T00:00:00.000", "2024-06-03T23:59:59.999")).toBe(
    "Jun 3, 2024",
  );
  expect(range("2023-12-30T12:00:00.000", "2024-01-02T12:00:00.000")).toBe(
    "Dec 30, 2023 – Jan 2, 2024",
  );
  locale.current = "es";
  expect(range("2024-06-03T08:00:00.000", "2024-07-09T08:00:00.000")).toBe(
    "3 jun – 9 jul 2024",
  );
});

test("a last use is in the browser's zone, to the hour", () => {
  // Half a day and more ahead of UTC. The space before "AM" is thin.
  const label = () =>
    lastUseLabel("2026-09-22T15:59:59Z").replaceAll("\u202f", " ");
  expect(label()).toBe("Sep 23, 2026, 5:00 AM");
  locale.current = "es";
  expect(label()).toBe("23 sept 2026, 5:00");
});
