import { currentFormatLocale } from "@/preferences/language";

// From kilobytes: Intl writes bytes out as "byte".
const UNITS = ["kilobyte", "megabyte", "gigabyte", "terabyte"];

/** A size in bytes, in its unit: "820 kB", "1.4 GB". */
export function sizeLabel(bytes: number): string {
  return format(bytes, "");
}

/** A speed in bytes per second: "4.2 MB/s". */
export function speedLabel(bytesPerSecond: number): string {
  return format(bytesPerSecond, "-per-second");
}

function format(bytes: number, per: string): string {
  let unit = 0;
  let value = Math.max(bytes, 0) / 1000;
  // Decimal units, as file managers and network speeds show them.
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return new Intl.NumberFormat(currentFormatLocale(), {
    style: "unit",
    unit: `${UNITS[unit]}${per}`,
    maximumFractionDigits: value >= 100 ? 0 : 1,
  }).format(value);
}
