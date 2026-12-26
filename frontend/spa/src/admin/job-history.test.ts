import { afterEach, expect, test, vi } from "vitest";
import type { HistoryHour } from "@/api/types.gen";
import { axisMarks, lastDays, linePath, total } from "./job-history";

vi.mock("@/preferences/language", () => ({ currentFormatLocale: () => "en" }));

afterEach(() => vi.unstubAllEnvs());

const photosAt = (hour: string, photos = 1): HistoryHour => ({
  hour: `${hour}:00:00.000Z`,
  photos,
  videos: 0,
  failed: 0,
});
/** The days with photos, and how many. */
const photosByDay = (history: HistoryHour[], now: string) =>
  lastDays(history, Date.parse(now))
    .filter(({ photos }) => photos > 0)
    .map(({ day, photos }) => [day, photos]);

test("the last 7 days up to today, those with nothing at 0", () => {
  vi.stubEnv("TZ", "UTC");
  const days = lastDays(
    [
      photosAt("2026-12-28T23", 9),
      photosAt("2026-12-29T00", 2),
      { hour: "2027-01-04T10:00:00.000Z", photos: 1, videos: 3, failed: 4 },
      { hour: "2027-01-04T11:00:00.000Z", photos: 1, videos: 0, failed: 1 },
    ],
    Date.parse("2027-01-04T11:30:00Z"),
  );
  expect(days.map(({ day }) => day)).toEqual([
    "2026-12-29",
    "2026-12-30",
    "2026-12-31",
    "2027-01-01",
    "2027-01-02",
    "2027-01-03",
    "2027-01-04",
  ]);
  expect(days[0]).toMatchObject({ photos: 2, videos: 0, failed: 0 });
  expect(days[1]).toMatchObject({ photos: 0, videos: 0, failed: 0 });
  expect(days[6]).toMatchObject({ photos: 2, videos: 3, failed: 5 });
  expect(total(days)).toEqual({ photos: 4, videos: 3, failed: 5 });
});

test("each hour falls on the browser's own day", () => {
  const history = [
    photosAt("2026-06-10T03"),
    photosAt("2026-06-10T04", 2),
    photosAt("2026-06-10T09", 4),
    photosAt("2026-06-10T10", 8),
  ];
  const now = "2026-06-11T12:00:00Z";
  vi.stubEnv("TZ", "America/New_York");
  expect(photosByDay(history, now)).toEqual([
    ["2026-06-09", 1],
    ["2026-06-10", 14],
  ]);
  vi.stubEnv("TZ", "Pacific/Kiritimati");
  expect(photosByDay(history, now)).toEqual([
    ["2026-06-10", 7],
    ["2026-06-11", 8],
  ]);
  // The day it starts in: 23:30 there.
  vi.stubEnv("TZ", "Asia/Kolkata");
  expect(photosByDay([photosAt("2026-06-10T18")], now)).toEqual([
    ["2026-06-10", 1],
  ]);
});

test("a day of 23 or of 25 hours is still one day", () => {
  vi.stubEnv("TZ", "Europe/Madrid");
  // The clocks go forward on March 29 and back on October 25.
  for (const [month, day, offsets] of [
    ["03", 29, [1, 2]],
    ["10", 25, [2, 1]],
  ] as const) {
    const history = [
      // Its first hour, and the first one of the next day.
      photosAt(`2026-${month}-${day - 1}T${24 - offsets[0]}`),
      photosAt(`2026-${month}-${day}T${24 - offsets[1]}`, 2),
    ];
    const now = `2026-${month}-${day + 2}T22:30:00Z`;
    expect(photosByDay(history, now)).toEqual([
      [`2026-${month}-${day}`, 1],
      [`2026-${month}-${day + 1}`, 2],
    ]);
    const days = lastDays([], Date.parse(now)).map((day) => day.day);
    expect(new Set(days).size).toBe(7);
  }
});

test("the axis reaches the most there is, on round whole numbers", () => {
  expect(axisMarks(0)).toEqual([0, 1]);
  expect(axisMarks(1)).toEqual([0, 1]);
  expect(axisMarks(3)).toEqual([0, 1, 2, 3]);
  expect(axisMarks(5)).toEqual([0, 2, 4, 6]);
  expect(axisMarks(5300)).toEqual([0, 2000, 4000, 6000]);
  expect(axisMarks(80_000)).toEqual([0, 20_000, 40_000, 60_000, 80_000]);
  for (const max of [7, 99, 101, 1234, 999_999]) {
    const marks = axisMarks(max);
    expect(marks.at(-1)).toBeGreaterThanOrEqual(max);
    expect(marks.length).toBeLessThanOrEqual(5);
  }
});

test("the line joins every value and never goes past them", () => {
  const path = linePath([0, 0, 10, 9, 0, 0, 5], 10);
  const curves = path
    .split(/[MC]/)
    .slice(1)
    .map((part) => part.split(" ").map((point) => point.split(",")));
  expect(curves.map((curve) => Number(curve.at(-1)?.[1]))).toEqual([
    100, 100, 0, 10, 100, 100, 50,
  ]);
  for (const [, y] of curves.flat()) {
    expect(Number(y)).toBeGreaterThanOrEqual(0);
    expect(Number(y)).toBeLessThanOrEqual(100);
  }
});
