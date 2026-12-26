import { beforeEach, expect, test, vi } from "vitest";
import {
  compactLabel,
  numberLabel,
  rateLabel,
  secondsLabel,
  shareLabel,
} from "./numbers";

const locale = vi.hoisted(() => ({ current: "en" }));
vi.mock("@/preferences/language", () => ({
  currentFormatLocale: () => locale.current,
}));

beforeEach(() => {
  locale.current = "en";
});

test("counts, whole and short", () => {
  expect(numberLabel(98_765)).toBe("98,765");
  expect(compactLabel(500)).toBe("500");
  expect(compactLabel(20_000)).toBe("20K");
  locale.current = "es";
  expect(numberLabel(98_765)).toBe("98.765");
  expect(compactLabel(20_000)).toBe("20\u00a0mil");
});

test("a share, however small", () => {
  expect(shareLabel(1)).toBe("100%");
  expect(shareLabel(0.8782)).toBe("87.8%");
  expect(shareLabel(0.0003)).toBe("0.03%");
  expect(shareLabel(0)).toBe("0%");
});

test("a speed and a few seconds, with two figures", () => {
  expect(rateLabel(0.8166)).toBe("0.82");
  expect(rateLabel(17.2)).toBe("17");
  expect(secondsLabel(0.2333)).toBe("0.23s");
  expect(secondsLabel(12.4)).toBe("12s");
  locale.current = "es";
  expect(rateLabel(3.41)).toBe("3,4");
  expect(secondsLabel(1.24)).toBe("1,2s");
});
