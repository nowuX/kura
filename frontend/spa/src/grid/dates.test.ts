import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { dayLabel, momentLabel, monthLabel } from "./dates";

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
