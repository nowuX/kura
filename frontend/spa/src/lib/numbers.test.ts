import { beforeEach, expect, test, vi } from "vitest";
import { compactLabel, numberLabel, shareLabel } from "./numbers";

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
