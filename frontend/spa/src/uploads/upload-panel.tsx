import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronDown, ChevronUp, RotateCw, X } from "lucide-react";
import { useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { useStore } from "@/lib/store";
import { m } from "@/paraglide/messages";
import type { FailedUpload, Upload, Uploads, UploadsState } from "./uploads";

const ROW_HEIGHT = 56;

/** The uploads of this tab, over any screen; nothing until there is one. */
export function UploadPanel({ uploads }: { uploads: Uploads }) {
  const state = useStore(uploads.store);
  const [isOpen, setIsOpen] = useState(true);
  const listId = useId();
  const {
    queued,
    sending,
    failed,
    uploaded,
    present,
    skipped,
    isStorageFull,
    isBusy,
  } = state;
  const counts = (
    [
      ["queued", queued, m.uploads_queued],
      ["uploaded", uploaded, m.uploads_uploaded],
      ["present", present, m.uploads_present],
      ["unsupported", skipped.unsupported, m.uploads_unsupported],
      ["too-large", skipped.tooLarge, m.uploads_too_large],
      ["too-many-pixels", skipped.tooManyPixels, m.uploads_too_many_pixels],
      ["failed", failed.length, m.uploads_failed],
    ] as const
  ).filter(([, count]) => count > 0);
  if (!isBusy && counts.length === 0) {
    return null;
  }
  const hasRows = sending.length + failed.length > 0;
  const status = isBusy
    ? m.uploading()
    : isStorageFull
      ? m.uploads_storage_full()
      : m.uploads_finished();
  return (
    <section
      aria-label={m.uploads()}
      className="fixed right-2 bottom-[calc(4rem+env(safe-area-inset-bottom))] left-2 z-20 flex flex-col rounded-xl border bg-popover text-popover-foreground shadow-lg sm:left-auto sm:w-96 md:right-4 md:bottom-4"
    >
      <header className="flex items-center gap-1 py-2 pr-2 pl-4">
        <div className="mr-auto min-w-0">
          <p role="status" className="font-medium text-sm">
            {status}
          </p>
          {counts.length > 0 && (
            <ul className="flex flex-wrap gap-x-3 text-muted-foreground text-xs">
              {counts.map(([key, count, label]) => (
                <li key={key}>{label({ count })}</li>
              ))}
            </ul>
          )}
        </div>
        {failed.length > 1 && (
          <Button
            variant="ghost"
            onClick={() => uploads.retry(failed.map(({ id }) => id))}
          >
            {m.retry_all()}
          </Button>
        )}
        {hasRows && (
          <Button
            variant="ghost"
            size="icon"
            aria-label={isOpen ? m.hide_uploads() : m.show_uploads()}
            aria-expanded={isOpen}
            aria-controls={listId}
            onClick={() => setIsOpen(!isOpen)}
          >
            {isOpen ? <ChevronDown aria-hidden /> : <ChevronUp aria-hidden />}
          </Button>
        )}
        {!isBusy && (
          <Button
            variant="ghost"
            size="icon"
            aria-label={m.close()}
            onClick={() => {
              uploads.clear();
              setIsOpen(true);
            }}
          >
            <X aria-hidden />
          </Button>
        )}
      </header>
      <div id={listId} hidden={!isOpen}>
        {isOpen && hasRows && <UploadList state={state} uploads={uploads} />}
      </div>
    </section>
  );
}

/** Only the rows in view, since a lost connection fails thousands. */
function UploadList({
  state: { sending, failed },
  uploads,
}: {
  state: UploadsState;
  uploads: Uploads;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const rows = [...sending, ...failed];
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT,
    getItemKey: (index) => rows[index]?.id ?? index,
    overscan: 3,
  });
  return (
    <div ref={scroller} className="max-h-[40dvh] overflow-y-auto border-t">
      <ul className="relative" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map(({ key, index, start, size }) => {
          const row = rows[index];
          return (
            row && (
              <li
                key={key}
                className="absolute inset-x-0 flex items-center gap-2 px-4"
                style={{ top: start, height: size }}
              >
                {"error" in row ? (
                  <FailedRow
                    upload={row}
                    onRetry={() => uploads.retry([row.id])}
                  />
                ) : (
                  <SendingRow upload={row} />
                )}
              </li>
            )
          );
        })}
      </ul>
    </div>
  );
}

function SendingRow({ upload: { file, progress } }: { upload: Upload }) {
  return (
    <div className="min-w-0 flex-1">
      <p className="truncate text-sm" title={file.name}>
        {file.name}
      </p>
      <progress
        aria-label={file.name}
        value={progress}
        className="h-1.5 w-full appearance-none overflow-hidden rounded-full bg-muted [&::-moz-progress-bar]:bg-primary [&::-webkit-progress-bar]:bg-muted [&::-webkit-progress-value]:bg-primary"
      />
    </div>
  );
}

function FailedRow({
  upload: { file, error },
  onRetry,
}: {
  upload: FailedUpload;
  onRetry: () => void;
}) {
  const reason = errorMessage(error);
  return (
    <>
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm" title={file.name}>
          {file.name}
        </p>
        <p className="truncate text-destructive text-xs" title={reason}>
          {reason}
        </p>
      </div>
      <Button
        variant="ghost"
        size="icon"
        aria-label={m.retry_upload({ name: file.name })}
        onClick={onRetry}
      >
        <RotateCw aria-hidden />
      </Button>
    </>
  );
}
