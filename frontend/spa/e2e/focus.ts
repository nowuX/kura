import type { Locator, Page } from "@playwright/test";
import { expect } from "./instance";

/** More than the stops of any page. */
const MOST_TABS = 40;

/** Whether a bar or anything else covers what has the focus. */
const IS_FOCUS_COVERED = `(() => {
  const focused = document.activeElement;
  const { left, right, top, bottom } = focused.getBoundingClientRect();
  return [top + 2, bottom - 2].some((y) => {
    const drawn = document.elementFromPoint((left + right) / 2, y);
    return !drawn || !focused.contains(drawn);
  });
})()`;
/** Whether the page can be scrolled sideways. */
export const IS_TOO_WIDE =
  "document.documentElement.scrollWidth > document.documentElement.clientWidth";

/** Goes to `target` with `key` alone, seeing where the focus is all the way. */
export async function goTo(page: Page, target: Locator, key = "Tab") {
  await expect(target).toBeVisible();
  for (let presses = 0; presses < MOST_TABS; presses += 1) {
    await page.keyboard.press(key);
    if (await page.evaluate("document.activeElement !== document.body")) {
      // A dialog takes a moment to be drawn.
      await expect
        .poll(() => page.evaluate(IS_FOCUS_COVERED), { timeout: 1_000 })
        .toBe(false);
    }
    if (await target.evaluate((node) => node.matches(":focus"))) {
      return;
    }
  }
  throw new Error(`${target} is not reached with ${key}`);
}
