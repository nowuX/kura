import { currentFormatLocale } from "@/preferences/language";

/** A count, in the UI language: "98,765". */
export function numberLabel(count: number): string {
  return new Intl.NumberFormat(currentFormatLocale()).format(count);
}

/** A round count where there is little room: "20K". */
export function compactLabel(count: number): string {
  return new Intl.NumberFormat(currentFormatLocale(), {
    notation: "compact",
  }).format(count);
}

/** A part of a whole, from 0 to 1: "87.8%", or "0.03%", never 0 for a few. */
export function shareLabel(share: number): string {
  return new Intl.NumberFormat(currentFormatLocale(), {
    style: "percent",
    maximumSignificantDigits: 3,
  }).format(share);
}

/** How many each second, where two figures are enough: "0.82", "17". */
export function rateLabel(rate: number): string {
  return new Intl.NumberFormat(currentFormatLocale(), {
    maximumSignificantDigits: 2,
  }).format(rate);
}

/** A few seconds, with two figures: "0.23s", "7.4s", "12s". */
export function secondsLabel(seconds: number): string {
  return new Intl.NumberFormat(currentFormatLocale(), {
    style: "unit",
    unit: "second",
    unitDisplay: "narrow",
    maximumSignificantDigits: 2,
  }).format(seconds);
}
