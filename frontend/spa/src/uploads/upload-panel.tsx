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
  const { queued, sending, failed, uploaded, isBusy } = state;
  if (!isBusy && failed.length === 0 && uploaded === 0) {
    return null;
  }
  const hasRows = sending.length + failed.length > 0;
  const counts = [
    queued > 0 && m.uploads_queued({ count: queued }),
    uploaded > 0 && m.uploads_uploaded({ count: uploaded }),
    failed.length > 0 && m.uploads_failed({ count: failed.length }),
  ].filter((count) => count !== false);
  return (
    <section
      aria-label={m.uploads()}
      className="fixed right-2 bottom-[calc(4rem+env(safe-area-inset-bottom))] left-2 z-20 flex flex-col rounded-xl border bg-popover text-popover-foreground shadow-lg sm:left-auto sm:w-96 md:right-4 md:bottom-4"
    >
      <header className="flex items-center gap-1 py-2 pr-2 pl-4">
        <div className="mr-auto min-w-0">
          <p role="status" className="font-medium text-sm">
            {isBusy ? m.uploading() : m.uploads_finished()}
          </p>
          <ul className="flex flex-wrap gap-x-3 text-muted-foreground text-xs">
            {counts.map((count) => (
              <li key={count}>{count}</li>
            ))}
          </ul>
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
