import { expect, test } from "vitest";
import type { Asset } from "@/api/types.gen";
import { cellBox, type PlacedMonth, step } from "./keyboard";
import type { MonthLayout } from "./layout";

function asset(id: string): Asset {
  return {
    id,
    captured_at: "2025-12-01T10:00:00.000",
    width: 100,
    height: 100,
    type: "photo",
    state: "ready",
  };
}

/**
 * A month of 100 px wide lines, `rows` giving each line's ids and the cells'
 * widths; `rest` when it has more to load.
 */
function month(
  name: string,
  rows: [string, number][][],
  rest = 0,
): PlacedMonth {
  const layout: MonthLayout = {
    lines: rows.map((row, index) => {
      let left = 0;
      return {
        key: row[0]?.[0] ?? "",
        headers: index === 0 ? [{ day: "2025-12-01", left: 0, width: 50 }] : [],
        cells: row.map(([id, width]) => {
          const cell = { asset: asset(id), left, width };
          left += width + 4;
          return cell;
        }),
        rowHeight: 100,
        height: 104 + (index === 0 ? 40 : 0),
      };
    }),
    restHeight: rest,
    height: 0,
  };
  return { month: name, layout };
}

const months = [
  month("2025-12", [
    [
      ["a", 30],
      ["b", 30],
      ["c", 30],
    ],
    [
      ["d", 60],
      ["e", 36],
    ],
  ]),
  month("2025-11", [
    [
      ["f", 50],
      ["g", 46],
    ],
  ]),
];

const to = (assetId: string, name = "2025-12") => ({
  kind: "asset",
  month: name,
  assetId,
});

test("left and right go through the grid's order, across lines and months", () => {
  expect(step(months, "a", "arrowright")).toEqual(to("b"));
  expect(step(months, "c", "arrowright")).toEqual(to("d"));
  expect(step(months, "e", "arrowright")).toEqual(to("f", "2025-11"));
  expect(step(months, "f", "arrowleft")).toEqual(to("e"));
  expect(step(months, "d", "arrowleft")).toEqual(to("c"));
  expect(step(months, "a", "arrowleft")).toBeUndefined();
  expect(step(months, "g", "arrowright")).toBeUndefined();
});

test("up and down go to the nearest one in the line above or below", () => {
  // `c` is at 68 to 98, nearest to `e` at 64 to 100.
  expect(step(months, "c", "arrowdown")).toEqual(to("e"));
  expect(step(months, "a", "arrowdown")).toEqual(to("d"));
  expect(step(months, "e", "arrowdown")).toEqual(to("g", "2025-11"));
  expect(step(months, "f", "arrowup")).toEqual(to("d"));
  expect(step(months, "e", "arrowup")).toEqual(to("c"));
  expect(step(months, "b", "arrowup")).toBeUndefined();
});

test("what is not loaded yet is loaded first", () => {
  const partial = [
    month("2025-12", [[["a", 50]]], 300),
    { month: "2025-11", layout: undefined },
  ];
  // Its own rest, before the next month.
  expect(step(partial, "a", "arrowright")).toEqual({
    kind: "load",
    month: "2025-12",
  });
  const whole = [month("2025-12", [[["a", 50]]]), partial[1] as PlacedMonth];
  expect(step(whole, "a", "arrowdown")).toEqual({
    kind: "load",
    month: "2025-11",
  });
  // The month before loads from its start: its end is needed.
  const after = [partial[0] as PlacedMonth, month("2025-11", [[["f", 50]]])];
  expect(step(after, "f", "arrowleft")).toEqual({
    kind: "load",
    month: "2025-12",
  });
  expect(step(after, "unknown", "arrowleft")).toBeUndefined();
});

test("a thumbnail's box is under its line's headers", () => {
  const layout = months[0]?.layout as MonthLayout;
  expect(cellBox(layout, "b", 1000)).toEqual({ top: 1040, bottom: 1140 });
  expect(cellBox(layout, "d", 1000)).toEqual({ top: 1144, bottom: 1244 });
});
