// The general rules of the keyboard shortcuts (design/frontend-grid.md).

/** Where the grid's links are, whose `Space` and `Enter` are the app's. */
export const GRID_ATTRIBUTE = "data-grid";

/**
 * The key of a shortcut, lower-cased, `Backspace` as `delete`; undefined when
 * the key is not the app's: with Ctrl, ⌘ or Alt, with `Shift` but on `?` and
 * `Space`, while typing or composing, `Space` and `Enter` on a button, a link
 * outside the grid or a video, and the arrows on a video.
 */
export function shortcutKey(event: KeyboardEvent): string | undefined {
  if (
    event.defaultPrevented ||
    event.ctrlKey ||
    event.metaKey ||
    event.altKey ||
    event.isComposing
  ) {
    return undefined;
  }
  const { target } = event;
  const element = target instanceof HTMLElement ? target : undefined;
  if (
    element &&
    (element.isContentEditable ||
      element.closest("input, textarea, select") !== null)
  ) {
    return undefined;
  }
  const key = event.key.toLowerCase();
  if (event.shiftKey && key !== "?" && key !== " ") {
    return undefined;
  }
  const isVideo = element instanceof HTMLVideoElement;
  if (key === " " || key === "enter") {
    const link = element?.closest("a");
    const isOtherLink =
      link != null && link.closest(`[${GRID_ATTRIBUTE}]`) === null;
    const isButton = element?.closest("button") != null;
    if (isButton || isVideo || isOtherLink) {
      return undefined;
    }
  }
  if (key.startsWith("arrow") && isVideo) {
    return undefined;
  }
  return key === "backspace" ? "delete" : key;
}

/** A dialog: it takes the keys while it is open, `Esc` included. */
export const DIALOG = '[aria-modal="true"], [role="alertdialog"]';

/** A dialog or a menu takes the keys while it is open, `Esc` included. */
export function isDialogOpen(): boolean {
  return document.querySelector(`${DIALOG}, [role="menu"]`) !== null;
}
