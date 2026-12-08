import { describe, expect, test } from "vitest";
import type { Asset } from "@/api/types.gen";
import { layoutMonth } from "./layout";

let nextId = 0;

function photo(day: string, ratio = 1.5): Asset {
  nextId += 1;
  return {
    id: `asset-${nextId}`,
    captured_at: `2026-09-${day}T12:00:00.000`,
    width: Math.round(1000 * ratio),
    height: 1000,
    type: "photo",
    state: "ready",
  };
}

function photos(day: string, count: number, ratio?: number): Asset[] {
  return Array.from({ length: count }, () => photo(day, ratio));
}

/** The right edge of the last cell of a line. */
function edge(line: { cells: { left: number; width: number }[] } | undefined) {
  const cell = line?.cells.at(-1);
  return cell ? cell.left + cell.width : undefined;
}

describe.each([360, 390, 800, 1280, 1920])("at %d px", (width) => {
  const ratios = [1.5, 0.75, 1, 1.78, 0.56, 2.4];
  const assets = Array.from({ length: 60 }, (_, index) =>
    photo("10", ratios[index % ratios.length]),
  );
  const { lines } = layoutMonth(assets, 0, width);

  test("every photo is drawn once, in order, keeping its shape", () => {
    const cells = lines.flatMap(({ cells }) => cells);
    expect(cells.map(({ asset }) => asset)).toEqual(assets);
    for (const line of lines) {
      for (const cell of line.cells) {
        const ratio = cell.asset.width / cell.asset.height;
        // Whole pixels: one off at most, on either side.
        expect(Math.abs(cell.width - ratio * line.rowHeight)).toBeLessThan(
          ratio + 1.5,
        );
      }
    }
  });

  test("rows fill the width exactly, except the last", () => {
    for (const line of lines.slice(0, -1)) {
      expect(edge(line)).toBe(width);
    }
    expect(edge(lines.at(-1))).toBeLessThanOrEqual(width);
  });

  test("no row is stretched much over the target", () => {
    const target = width < 640 ? 120 : 200;
    for (const line of lines) {
      expect(line.rowHeight).toBeLessThanOrEqual(target * 1.3);
    }
  });

  test("photos are 4 px apart", () => {
    for (const { cells } of lines) {
      for (const [index, cell] of cells.slice(1).entries()) {
        const before = cells[index];
        expect(
          cell.left - (before ? before.left + before.width : 0),
        ).toBeCloseTo(4, -0.5);
      }
    }
  });
});

test("the last row of a day is not stretched", () => {
  const [line, ...others] = layoutMonth([photo("10")], 0, 1200).lines;
  expect(others).toEqual([]);
  expect(line?.rowHeight).toBe(200);
  expect(line?.cells[0]?.width).toBe(300);
});

test("small days share a row, each with its own header", () => {
  const assets = [photo("20"), ...photos("19", 2), photo("17")];
  const { lines, height } = layoutMonth(assets, 0, 1600);
  expect(lines).toHaveLength(1);
  expect(lines[0]?.headers).toEqual([
    { day: "2026-09-20", left: 0, width: 300 },
    { day: "2026-09-19", left: 316, width: 604 },
    { day: "2026-09-17", left: 936, width: 300 },
  ]);
  expect(lines[0]?.cells.map(({ left }) => left)).toEqual([0, 316, 620, 936]);
  expect(height).toBe(40 + 200 + 4);
});

test("a day that does not fit starts a new row", () => {
  const { lines } = layoutMonth([photo("20"), photo("19")], 0, 340);
  expect(lines.map(({ headers }) => headers[0]?.day)).toEqual([
    "2026-09-20",
    "2026-09-19",
  ]);
});

test("a day of several rows shares none", () => {
  const assets = [photo("20"), ...photos("19", 9), photo("18")];
  const { lines } = layoutMonth(assets, 0, 1280);
  expect(lines[0]?.headers.map(({ day }) => day)).toEqual(["2026-09-20"]);
  expect(lines[1]?.headers.map(({ day }) => day)).toEqual(["2026-09-19"]);
  expect(lines.at(-1)?.headers.map(({ day }) => day)).toEqual(["2026-09-18"]);
  expect(lines.filter(({ headers }) => headers.length > 0)).toHaveLength(3);
});

test("a day of narrow photos keeps room for its header", () => {
  const { lines } = layoutMonth([photo("20", 0.1), photo("19")], 0, 1280);
  expect(lines[0]?.headers).toEqual([
    { day: "2026-09-20", left: 0, width: 100 },
    { day: "2026-09-19", left: 116, width: 300 },
  ]);
});

test.each([
  ["a panorama", 20],
  ["a thread", 0.001],
])("%s fits the width with its shape", (_, ratio) => {
  const { lines } = layoutMonth([photo("20", ratio)], 0, 390);
  const [line] = lines;
  expect(edge(line)).toBeLessThanOrEqual(390);
  expect(line?.rowHeight).toBeGreaterThanOrEqual(1);
});

test("an empty month has nothing", () => {
  expect(layoutMonth([], 0, 1280)).toEqual({
    lines: [],
    restHeight: 0,
    height: 0,
  });
});

test("what is not loaded takes about the space it will", () => {
  const assets = photos("10", 300, 1.4);
  const real = layoutMonth(assets, 0, 1280).height;
  const estimated = layoutMonth([], 300, 1280).height;
  expect(estimated / real).toBeGreaterThan(0.8);
  expect(estimated / real).toBeLessThan(1.25);

  const half = layoutMonth(assets.slice(0, 150), 150, 1280);
  expect(half.restHeight).toBeGreaterThan(0);
  expect(half.height / real).toBeCloseTo(1, 0);
});

test("photos too narrow to fill a row neither overlap nor leave it", () => {
  const { lines } = layoutMonth(photos("10", 200, 0.001), 0, 361);
  const cells = lines.flatMap(({ cells }) => cells);
  expect(cells).toHaveLength(200);
  for (const line of lines) {
    expect(line.rowHeight).toBeGreaterThanOrEqual(1);
    expect(edge(line)).toBeLessThanOrEqual(361);
    for (const [index, cell] of line.cells.slice(1).entries()) {
      const before = line.cells[index];
      expect(cell.left).toBeGreaterThan((before?.left ?? 0) + 1);
    }
  }
});

test("assets are grouped under the day their view gives", () => {
  const assets = [photo("10"), photo("10"), photo("09")];
  const days = ["2026-10-01", "2026-09-30", "2026-09-30"];
  const dayOf = (asset: Asset) => days[assets.indexOf(asset)] ?? "";
  const { lines } = layoutMonth(assets, 0, 1280, dayOf);
  const headers = lines.flatMap(({ headers }) => headers.map(({ day }) => day));
  expect(headers).toEqual(["2026-10-01", "2026-09-30"]);
});
