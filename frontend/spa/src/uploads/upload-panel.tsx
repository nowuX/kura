import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowUp,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Clock,
  RotateCcw,
  RotateCw,
  Trash2,
  X,
} from "lucide-react";
import { useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { useStore } from "@/lib/store";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { sizeLabel, speedLabel } from "./sizes";
import type {
  FailedUpload,
  QueuedUpload,
  TrashedUpload,
  Upload,
  Uploads,
  UploadsState,
} from "./uploads";

const ROW_HEIGHT = 60;

/** How each count reads at a glance. */
const TONES = {
  muted: "text-muted-foreground",
  done: "text-emerald-600 dark:text-emerald-400",
  present: "text-amber-600 dark:text-amber-400",
  failed: "text-destructive",
} as const;

const BAR =
  "h-1.5 w-full appearance-none overflow-hidden rounded-full bg-muted [&::-moz-progress-bar]:bg-primary [&::-webkit-progress-bar]:bg-muted [&::-webkit-progress-value]:bg-primary";

/** The uploads of this tab, over any screen; nothing until there is one. */
export function UploadPanel({ uploads }: { uploads: Uploads }) {
  const state = useStore(uploads.store);
  const [isOpen, setIsOpen] = useState(true);
  const listId = useId();
  const {
    queued,
    sending,
    failed,
    inTrash,
    uploaded,
    present,
    presentAdded,
    notAdded,
    skipped,
    isStorageFull,
    isBusy,
    speed,
  } = state;
  const counts = (
    [
      ["queued", queued, m.uploads_queued, "muted"],
      ["uploaded", uploaded, m.uploads_uploaded, "done"],
      ["present", present, m.uploads_present, "present"],
      ["present-added", presentAdded, m.uploads_present_added, "present"],
      ["in-trash", inTrash.length, m.uploads_in_trash, "present"],
      ["unsupported", skipped.unsupported, m.uploads_unsupported, "muted"],
      ["too-large", skipped.tooLarge, m.uploads_too_large, "muted"],
      [
        "too-many-pixels",
        skipped.tooManyPixels,
        m.uploads_too_many_pixels,
        "muted",
      ],
      ["failed", failed.length, m.uploads_failed, "failed"],
      // Counted already as uploaded or present.
      ["not-added", notAdded, m.uploads_not_added, "failed"],
    ] as const
  ).filter(([, count]) => count > 0);
  if (!isBusy && counts.length === 0) {
    return null;
  }
  const remaining = queued + sending.length;
  const processed =
    uploaded +
    present +
    presentAdded +
    inTrash.length +
    skipped.unsupported +
    skipped.tooLarge +
    skipped.tooManyPixels +
    failed.length;
  const total = remaining + processed;
  const inFlight = sending.reduce((sum, { progress }) => sum + progress, 0);
  const hasRows = remaining + failed.length + inTrash.length > 0;
  const status = isBusy
    ? m.uploading()
    : isStorageFull
      ? m.uploads_storage_full()
      : m.uploads_finished();
  return (
    <section
      aria-label={m.uploads()}
      className="fixed right-2 bottom-[calc(4rem+env(safe-area-inset-bottom))] left-2 z-20 flex flex-col overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-lg sm:left-auto sm:w-96 md:right-4 md:bottom-4"
    >
      <header className="flex flex-col gap-2 px-4 pt-3 pb-3">
        <div className="flex items-start gap-1">
          <div className="mr-auto min-w-0">
            <p
              role="status"
              className={cn(
                "font-medium",
                isStorageFull && !isBusy && "text-destructive",
              )}
            >
              {status}
            </p>
            <p className="text-muted-foreground text-xs tabular-nums">
              {m.uploads_processed({ processed, total })}
              {isBusy && speed !== undefined && ` · ${speedLabel(speed)}`}
            </p>
          </div>
          {failed.length > 1 && (
            <Button
              variant="ghost"
              onClick={() => uploads.retry(failed.map(({ id }) => id))}
            >
              <RotateCw aria-hidden />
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
        </div>
        {counts.length > 0 && (
          <ul className="flex flex-wrap gap-x-3 gap-y-0.5 font-medium text-xs tabular-nums">
            {counts.map(([key, count, label, tone]) => (
              <li key={key} className={TONES[tone]}>
                {label({ count })}
              </li>
            ))}
          </ul>
        )}
        {isBusy && total > 0 && (
          <progress
            aria-label={m.uploads()}
            value={(processed + inFlight) / total}
            className={BAR}
          />
        )}
      </header>
      <div id={listId} hidden={!isOpen}>
        {isOpen && hasRows && <UploadList state={state} uploads={uploads} />}
      </div>
    </section>
  );
}

type Row =
  | { kind: "sending"; upload: Upload }
  | { kind: "failed"; upload: FailedUpload }
  | { kind: "trashed"; upload: TrashedUpload }
  | { kind: "queued"; upload: QueuedUpload };

/** Only the rows in view, since thousands can be queued or fail at once. */
function UploadList({
  state: { sending, failed, inTrash, waiting },
  uploads,
}: {
  state: UploadsState;
  uploads: Uploads;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const rows: Row[] = [
    ...sending.map((upload) => ({ kind: "sending", upload }) as const),
    ...failed.map((upload) => ({ kind: "failed", upload }) as const),
    ...inTrash.map((upload) => ({ kind: "trashed", upload }) as const),
    ...waiting.map((upload) => ({ kind: "queued", upload }) as const),
  ];
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT,
    getItemKey: (index) => rows[index]?.upload.id ?? index,
    overscan: 3,
  });
  return (
    <div
      ref={scroller}
      className="max-h-[40dvh] overflow-y-auto border-t px-2 py-1"
    >
      <ul className="relative" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map(({ key, index, start, size }) => {
          const row = rows[index];
          return (
            row && (
              <li
                key={key}
                className="absolute inset-x-0 py-1"
                style={{ top: start, height: size }}
              >
                <div className="flex h-full items-center gap-3 rounded-lg bg-muted/60 pr-1 pl-3">
                  {row.kind === "failed" ? (
                    <FailedRow
                      upload={row.upload}
                      onRetry={() => uploads.retry([row.upload.id])}
                    />
                  ) : row.kind === "trashed" ? (
                    <TrashedRow
                      upload={row.upload}
                      onRestore={() => uploads.restore(row.upload.id)}
                    />
                  ) : row.kind === "sending" ? (
                    <SendingRow
                      upload={row.upload}
                      onCancel={() => uploads.cancel([row.upload.id])}
                    />
                  ) : (
                    <QueuedRow
                      upload={row.upload}
                      onCancel={() => uploads.cancel([row.upload.id])}
                    />
                  )}
                </div>
              </li>
            )
          );
        })}
      </ul>
    </div>
  );
}

function SendingRow({
  upload: { file, progress },
  onCancel,
}: {
  upload: Upload;
  onCancel: () => void;
}) {
  return (
    <>
      <ArrowUp aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <p className="flex gap-2 text-sm">
          <span className="truncate" title={file.name}>
            {file.name}
          </span>
          <span className="ml-auto shrink-0 text-muted-foreground text-xs tabular-nums leading-5">
            {sizeLabel(file.size)}
          </span>
        </p>
        <progress aria-label={file.name} value={progress} className={BAR} />
      </div>
      <CancelButton name={file.name} onCancel={onCancel} />
    </>
  );
}

function QueuedRow({
  upload: { file },
  onCancel,
}: {
  upload: QueuedUpload;
  onCancel: () => void;
}) {
  return (
    <>
      <Clock aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm" title={file.name}>
          {file.name}
        </p>
        <p className="text-muted-foreground text-xs tabular-nums">
          {sizeLabel(file.size)}
        </p>
      </div>
      <CancelButton name={file.name} onCancel={onCancel} />
    </>
  );
}

/** Leaves a file out of the upload. */
function CancelButton({
  name,
  onCancel,
}: {
  name: string;
  onCancel: () => void;
}) {
  return (
    <Button
      variant="ghost"
      size="icon"
      aria-label={m.cancel_upload({ name })}
      onClick={onCancel}
    >
      <X aria-hidden />
    </Button>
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
      <CircleAlert aria-hidden className="size-4 shrink-0 text-destructive" />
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

function TrashedRow({
  upload: { file, isRestoring, error },
  onRestore,
}: {
  upload: TrashedUpload;
  onRestore: () => void;
}) {
  const reason = error === undefined ? undefined : errorMessage(error);
  return (
    <>
      <Trash2 aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <p className="flex gap-2 text-sm">
          <span className="truncate" title={file.name}>
            {file.name}
          </span>
          <span className="ml-auto shrink-0 text-muted-foreground text-xs tabular-nums leading-5">
            {sizeLabel(file.size)}
          </span>
        </p>
        <p
          aria-live="polite"
          className={cn(
            "truncate text-xs",
            reason === undefined ? TONES.present : "text-destructive",
          )}
          title={reason}
        >
          {reason ?? m.upload_in_trash()}
        </p>
      </div>
      <Button
        variant="ghost"
        size="icon"
        aria-label={m.restore_upload({ name: file.name })}
        disabled={isRestoring}
        onClick={onRestore}
      >
        <RotateCcw aria-hidden />
      </Button>
    </>
  );
}
