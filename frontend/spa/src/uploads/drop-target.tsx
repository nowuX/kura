import { useEffect, useState } from "react";
import { m } from "@/paraglide/messages";
import type { Uploads } from "./uploads";

/** Longer than browsers wait to repeat `dragover`. */
const OVER_MS = 600;

/**
 * Takes the files dropped on the window while a grid is shown, into `album`
 * too on an album's page.
 */
export function DropTarget({
  uploads,
  album,
}: {
  uploads: Uploads;
  album?: string;
}) {
  const [isOver, setIsOver] = useState(false);

  useEffect(() => {
    /** What is dragged comes from this page. */
    let isOwn = false;
    const takes = (event: DragEvent) =>
      !isOwn && event.dataTransfer?.types.includes("Files") === true;

    const onDragStart = () => {
      isOwn = true;
    };
    // Nothing is dragged when the pointer moves: the end of a drag whose
    // element is gone is not told.
    const onDragEnd = () => {
      isOwn = false;
    };
    let hideTimer: ReturnType<typeof setTimeout> | undefined;
    const hide = () => {
      clearTimeout(hideTimer);
      setIsOver(false);
    };
    const onDragOver = (event: DragEvent) => {
      if (takes(event)) {
        event.preventDefault();
        setIsOver(true);
        // It repeats while over the window; leaving it is told differently by
        // each browser.
        clearTimeout(hideTimer);
        hideTimer = setTimeout(hide, OVER_MS);
      }
    };
    const onDrop = (event: DragEvent) => {
      hide();
      if (takes(event) && event.dataTransfer) {
        event.preventDefault();
        uploads.add(droppedFiles(event.dataTransfer), album);
      }
    };

    window.addEventListener("dragstart", onDragStart);
    window.addEventListener("dragend", onDragEnd);
    window.addEventListener("pointermove", onDragEnd);
    window.addEventListener("dragenter", onDragOver);
    window.addEventListener("dragover", onDragOver);
    window.addEventListener("drop", onDrop);
    return () => {
      clearTimeout(hideTimer);
      window.removeEventListener("dragstart", onDragStart);
      window.removeEventListener("dragend", onDragEnd);
      window.removeEventListener("pointermove", onDragEnd);
      window.removeEventListener("dragenter", onDragOver);
      window.removeEventListener("dragover", onDragOver);
      window.removeEventListener("drop", onDrop);
    };
  }, [uploads, album]);

  return (
    isOver && (
      <div className="pointer-events-none fixed inset-0 z-40 grid place-items-center bg-background/80 p-4">
        <p className="rounded-xl border-2 border-dashed border-ring px-8 py-12 font-medium text-lg">
          {m.drop_to_upload()}
        </p>
      </div>
    )
  );
}

/** Folders, which cannot be read as a file, are left out. */
function droppedFiles({ items, files }: DataTransfer): File[] {
  const entries = [...items]
    .filter(({ kind }) => kind === "file")
    .map((item) => item.webkitGetAsEntry());
  return [...files].filter((_, index) => !entries[index]?.isDirectory);
}
