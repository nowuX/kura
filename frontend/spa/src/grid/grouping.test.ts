import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { AssetDetail, BucketItem } from "@/api/types.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import {
  daysLeft,
  daysLeftLabel,
  groupingOf,
  isInView,
  monthIn,
} from "./grouping";

const locale = vi.hoisted(() => ({ current: "en-US" }));
vi.mock("@/preferences/language", () => ({
  currentFormatLocale: () => locale.current,
}));

const DAY_MS = 24 * 60 * 60 * 1000;

function item(fields: Partial<BucketItem>): BucketItem {
  return {
    id: "0193",
    captured_at: "2020-01-01T10:00:00.000",
    width: 4,
    height: 3,
    type: "photo",
    state: "ready",
    favorite: false,
    archived: false,
    ...fields,
  };
}

beforeEach(() => {
  // 30 September 2026, 12:00 in Madrid.
  vi.useFakeTimers({ now: new Date("2026-09-30T10:00:00Z") });
  vi.stubEnv("TZ", "Europe/Madrid");
  locale.current = "en-US";
  overwriteGetLocale(() => "en");
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
});

test("grids by capture date group by the stored local capture day", () => {
  for (const view of ["timeline", "favorites", "archive"] as const) {
    const { dayOf, label } = groupingOf(view);
    expect(dayOf(item({ captured_at: "2026-09-22T23:30:00.000" }))).toBe(
      "2026-09-22",
    );
    expect(label("2026-09-22")).toBe("Tue, Sep 22");
  }
});

test("Recently added groups by the local day of the upload", () => {
  const { dayOf, label } = groupingOf("recent");
  // Still 31 August in UTC, already 1 September in Madrid.
  expect(dayOf(item({ uploaded_at: "2026-08-31T22:30:00.000Z" }))).toBe(
    "2026-09-01",
  );
  expect(label("2026-09-30")).toBe("Uploaded today");
  expect(label("2026-09-29")).toBe("Sep 29");
  expect(label("2025-11-12")).toBe("Nov 12, 2025");
});

test("the trash groups by the local day of the deletion", () => {
  const { dayOf, label } = groupingOf("trash");
  expect(dayOf(item({ trashed_at: "2026-09-29T23:00:00.000Z" }))).toBe(
    "2026-09-30",
  );
  expect(label("2026-09-30")).toBe("Deleted today");
  expect(label("2026-09-02")).toBe("Deleted on Sep 2");
});

test("days left are rounded up, and less than a day at 0 or less", () => {
  const now = Date.now();
  const trashed = (ago: number) => new Date(now - ago).toISOString();
  expect(daysLeft(trashed(0), 30)).toBe(30);
  expect(daysLeft(trashed(-1000), 30)).toBe(30);
  expect(daysLeft(trashed(DAY_MS / 2), 30)).toBe(30);
  expect(daysLeft(trashed(29.5 * DAY_MS), 30)).toBe(1);
  expect(daysLeft(trashed(30 * DAY_MS), 30)).toBe(0);
  expect(daysLeft(trashed(30.5 * DAY_MS), 30)).toBeLessThanOrEqual(0);
  expect(daysLeftLabel(30)).toBe("30 days");
  expect(daysLeftLabel(1)).toBe("1 day");
  expect(daysLeftLabel(0)).toBe("less than a day");
  expect(daysLeftLabel(-1)).toBe("less than a day");
});

test("labels follow the language", () => {
  overwriteGetLocale(() => "es");
  locale.current = "es";
  expect(groupingOf("recent").label("2026-09-30")).toBe("Subidos hoy");
  expect(groupingOf("trash").label("2026-09-02")).toBe("Eliminados el 2 sept");
  expect(daysLeftLabel(1)).toBe("1 día");
  expect(daysLeftLabel(5)).toBe("5 días");
  expect(daysLeftLabel(0)).toBe("menos de un día");
});

test("each view finds an asset in its own month, UTC for instants", () => {
  const asset = {
    captured_at: "2026-09-01T00:30:00.000",
    // 1 September in Madrid, still August in UTC.
    uploaded_at: "2026-08-31T22:30:00.000Z",
    trashed_at: "2026-10-31T23:30:00.000Z",
  };
  expect(monthIn("timeline", asset)).toBe("2026-09");
  expect(monthIn("favorites", asset)).toBe("2026-09");
  expect(monthIn("archive", asset)).toBe("2026-09");
  expect(monthIn("recent", asset)).toBe("2026-08");
  expect(monthIn("trash", asset)).toBe("2026-10");
  expect(monthIn("trash", { ...asset, trashed_at: undefined })).toBeUndefined();
});

test("an asset is in the views its flags allow", () => {
  const detail = (flags: Partial<AssetDetail>): AssetDetail => ({
    captured_at: "2026-09-01T00:30:00.000",
    uploaded_at: "2026-09-01T00:30:00.000Z",
    file_name: "a.jpg",
    type: "photo",
    favorite: false,
    archived: false,
    trashed: false,
    ...flags,
  });
  const views = [
    "timeline",
    "favorites",
    "recent",
    "archive",
    "trash",
  ] as const;
  const inViews = (flags: Partial<AssetDetail>) =>
    views.filter((view) => isInView(view, detail(flags)));
  expect(inViews({})).toEqual(["timeline", "recent"]);
  expect(inViews({ favorite: true })).toEqual([
    "timeline",
    "favorites",
    "recent",
  ]);
  expect(inViews({ favorite: true, archived: true })).toEqual(["archive"]);
  expect(inViews({ archived: true, trashed: true })).toEqual(["trash"]);
});
