import { expect, test, vi } from "vitest";
import { sizeLabel, speedLabel } from "./sizes";

const locale = vi.hoisted(() => ({ current: "en" }));

vi.mock("@/preferences/language", () => ({
  currentFormatLocale: () => locale.current,
}));

test("a size in its unit", () => {
  expect(sizeLabel(0)).toBe("0 kB");
  expect(sizeLabel(512)).toBe("0.5 kB");
  expect(sizeLabel(820_000)).toBe("820 kB");
  expect(sizeLabel(1_440_000_000)).toBe("1.4 GB");
  expect(sizeLabel(123_456_789)).toBe("123 MB");
});

test("a speed, in the language", () => {
  expect(speedLabel(4_230_000)).toBe("4.2 MB/s");
  locale.current = "es";
  expect(speedLabel(4_230_000)).toBe("4,2 MB/s");
});
