import type { AssetDetail, BucketItem } from "@/api/types.gen";
import { m } from "@/paraglide/messages";
import { dayLabel, localDay, shortDayLabel } from "./dates";
import { type GridView, isAlbumView } from "./month-query";

const DAY_MS = 24 * 60 * 60 * 1000;

/**
 * How a grid groups its assets in days (design/frontend-screens.md): by the
 * capture date, or Recently added by the local upload day and the trash by the
 * local deletion day, inside the UTC months `api` groups them in.
 */
export interface Grouping {
  /** The day of an asset, `YYYY-MM-DD`. */
  dayOf: (asset: BucketItem) => string;
  /** The header of a day. */
  label: (day: string) => string;
}

const byCapture: Grouping = {
  dayOf: (asset) => asset.captured_at.slice(0, 10),
  label: dayLabel,
};

const byUpload: Grouping = {
  dayOf: (asset) => localDay(asset.uploaded_at ?? asset.captured_at),
  label: (day) =>
    day === localDay(Date.now()) ? m.uploaded_today() : shortDayLabel(day),
};

const byDeletion: Grouping = {
  dayOf: (asset) => localDay(asset.trashed_at ?? asset.captured_at),
  label: (day) =>
    day === localDay(Date.now())
      ? m.deleted_today()
      : m.deleted_on({ date: shortDayLabel(day) }),
};

/**
 * The month `view` puts an asset in, from a grid item or its detail: that of
 * the local capture date, or in Recently added and the trash the UTC month of
 * the upload or deletion (`api` writes those instants in UTC); none when it
 * lacks that instant.
 */
export function monthIn(
  view: GridView,
  asset: { captured_at: string; uploaded_at?: string; trashed_at?: string },
): string | undefined {
  switch (view) {
    case "recent":
      return asset.uploaded_at?.slice(0, 7);
    case "trash":
      return asset.trashed_at?.slice(0, 7);
    default:
      return asset.captured_at.slice(0, 7);
  }
}

/**
 * Whether an asset, from its detail, can be in `view` (design/api.md); in an
 * album, whether it is there only its months tell.
 */
export function isInView(
  view: GridView,
  { favorite, archived, trashed }: AssetDetail,
): boolean {
  if (isAlbumView(view)) {
    return !trashed;
  }
  switch (view) {
    case "favorites":
      return favorite && !archived && !trashed;
    case "archive":
      return archived && !trashed;
    case "trash":
      return trashed;
    default:
      return !archived && !trashed;
  }
}

export function groupingOf(view: GridView): Grouping {
  switch (view) {
    case "recent":
      return byUpload;
    case "trash":
      return byDeletion;
    default:
      return byCapture;
  }
}

/**
 * Whole days an asset trashed at `trashedAt` has left before the daily purge,
 * rounded up; 0 or less once past the retention. Never more than the
 * retention, even with the browser's clock behind the server's.
 */
export function daysLeft(
  trashedAt: string,
  retentionDays: number,
  now = Date.now(),
): number {
  const end = Date.parse(trashedAt) + retentionDays * DAY_MS;
  return Math.min(Math.ceil((end - now) / DAY_MS), retentionDays);
}

/** "3 days", or "less than a day" at 0 or less. */
export function daysLeftLabel(days: number): string {
  return days > 0 ? m.days_left({ count: days }) : m.less_than_a_day();
}
