import { useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  ArchiveRestore,
  BookMinus,
  BookPlus,
  Download,
  Heart,
  HeartOff,
  type LucideIcon,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import {
  type ComponentProps,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { createPortal } from "react-dom";
import {
  AddedNotice,
  AddToAlbum,
  type ChosenAlbum,
} from "@/albums/add-to-album";
import type { BulkAction } from "@/api/types.gen";
import { ConfirmForever } from "@/components/confirm-forever";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { originalUrl } from "@/lib/media";
import { isDialogOpen, shortcutKey } from "@/lib/shortcuts";
import { useStore } from "@/lib/store";
import { m } from "@/paraglide/messages";
import { HeaderSlot } from "@/shell/header-slot";
import {
  type BarAction,
  barActionsOf,
  isAllFlagged,
  leavesView,
  runBulk,
} from "./bulk";
import { cellAfter, cellLink, focusedCell } from "./keyboard";
import { albumOf, type GridView } from "./month-query";
import { type Selected, useSelection } from "./selection";

/**
 * Over the top bar while something is selected: the count and the view's
 * actions (design/frontend-grid.md).
 */
export function SelectionBar({ view }: { view: GridView }) {
  const queryClient = useQueryClient();
  const selection = useSelection();
  const selected = useStore(selection.store);
  const slot = useContext(HeaderSlot);
  const clearButton = useRef<HTMLButtonElement>(null);
  const [isBusy, setIsBusy] = useState(false);
  /** Shown while the selection is the one left when it failed. */
  const [failure, setFailure] = useState<{ error: unknown; left: Selected }>();
  /** Shown while the selection is the one added to the album. */
  const [added, setAdded] = useState<{ album: ChosenAlbum; left: Selected }>();
  const [isChoosingAlbum, setIsChoosingAlbum] = useState(false);
  const actions = barActionsOf(view);
  const hasFavoriteToggle = actions.includes("toggle_favorite");
  const hasArchiveToggle = actions.includes("toggle_archive");
  // Only a month's items changing can turn the favorite or archive button.
  const subscribe = useCallback(
    (listener: () => void) =>
      hasFavoriteToggle || hasArchiveToggle
        ? queryClient.getQueryCache().subscribe(({ type }) => {
            if (type === "added" || type === "updated" || type === "removed") {
              listener();
            }
          })
        : () => {},
    [queryClient, hasFavoriteToggle, hasArchiveToggle],
  );
  const readAllFavorite = () =>
    hasFavoriteToggle && isAllFlagged(queryClient, view, selected, "favorite");
  const allFavorite = useSyncExternalStore(
    subscribe,
    readAllFavorite,
    readAllFavorite,
  );
  const readAllArchived = () =>
    hasArchiveToggle && isAllFlagged(queryClient, view, selected, "archived");
  const allArchived = useSyncExternalStore(
    subscribe,
    readAllArchived,
    readAllArchived,
  );

  /**
   * Acts on `ids`, what is selected when it starts unless given, in `album`
   * for the album actions; tells whether it was done.
   */
  const run = async (
    action: BulkAction,
    ids?: readonly string[],
    album?: string,
  ): Promise<boolean> => {
    selection.stopRange();
    const target = ids ?? [...selection.store.get().keys()];
    setIsBusy(true);
    setFailure(undefined);
    setAdded(undefined);
    try {
      await runBulk(
        target,
        action,
        (batch) => {
          if (leavesView(view, action)) {
            selection.deselect(batch);
          }
        },
        album,
      );
      return true;
    } catch (error) {
      setFailure({ error, left: selection.store.get() });
      // The button that was pressed may have been disabled meanwhile.
      if (document.activeElement === document.body) {
        clearButton.current?.focus();
      }
      return false;
    } finally {
      setIsBusy(false);
    }
  };

  /** What `Delete` asked to delete forever, and where the focus goes after. */
  const [asked, setAsked] = useState<{
    ids: readonly string[];
    returnTo: HTMLElement | null;
    from?: string;
    next?: string;
  }>();
  const [isAsking, setIsAsking] = useState(false);
  /**
   * Passes the focus from `from`, which left, to `to`, unless it went
   * elsewhere meanwhile.
   */
  const passFocus = (from: string | undefined, to: string | undefined) => {
    const { activeElement, body } = document;
    const isStill =
      focusedCell() === from ||
      activeElement === null ||
      activeElement === body;
    if (!from || !to || !isStill || isDialogOpen()) {
      return;
    }
    selection.focus.current = to;
    selection.focus.pending = undefined;
    cellLink(to)?.focus({ preventScroll: true });
  };

  // `Esc` clears the selection; `Delete` does what the trash button does, on
  // the selection or else on the focused asset; the focus, on an asset that
  // leaves, goes on to the next one.
  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const key = shortcutKey(event);
    if ((key !== "escape" && key !== "delete") || isDialogOpen()) {
      return;
    }
    const selectedIds = [...selection.store.get().keys()];
    if (key === "escape") {
      // As its button, not while an action runs.
      if (selectedIds.length > 0 && !isBusy) {
        event.preventDefault();
        selection.clear();
      }
      return;
    }
    const focused = focusedCell();
    const ids = selectedIds.length > 0 ? selectedIds : focused ? [focused] : [];
    // Held, it would go on through the next ones.
    if (ids.length === 0 || isBusy || event.repeat) {
      return;
    }
    event.preventDefault();
    const leaving = new Set(ids);
    const from = focused && leaving.has(focused) ? focused : undefined;
    const next = from && cellAfter(from, leaving);
    if (view === "trash") {
      selection.stopRange();
      const { activeElement } = document;
      const returnTo =
        activeElement instanceof HTMLElement ? activeElement : null;
      setAsked({ ids, returnTo, from, next });
      setIsAsking(true);
    } else {
      // Moving to the trash never asks: the trash is the undo.
      run("trash", ids).then((isDone) => isDone && passFocus(from, next));
    }
  });
  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const [only] = selected.size === 1 ? selected.keys() : [];
  const button = (action: BulkAction, Icon: LucideIcon, label: string) => (
    <BarButton
      key={action}
      Icon={Icon}
      label={label}
      disabled={isBusy}
      onClick={() => run(action)}
    />
  );
  const actionButton = (action: BarAction): ReactNode => {
    switch (action) {
      case "toggle_favorite":
        return allFavorite
          ? button("unfavorite", HeartOff, m.unfavorite())
          : button("favorite", Heart, m.favorite());
      case "toggle_archive":
        return allArchived
          ? button("unarchive", ArchiveRestore, m.unarchive())
          : button("archive", Archive, m.archive());
      case "add_to_album":
        return (
          <BarButton
            key={action}
            Icon={BookPlus}
            label={m.add_to_album()}
            disabled={isBusy}
            onClick={() => {
              selection.stopRange();
              setIsChoosingAlbum(true);
            }}
          />
        );
      case "remove_from_album":
        return (
          <BarButton
            key={action}
            Icon={BookMinus}
            label={m.remove_from_album()}
            disabled={isBusy}
            onClick={() => run("album_remove", undefined, albumOf(view))}
          />
        );
      case "remove_favorite":
        return button("unfavorite", HeartOff, m.remove_from_favorites());
      case "archive":
        return button("archive", Archive, m.archive());
      case "unarchive":
        return button("unarchive", ArchiveRestore, m.unarchive());
      case "trash":
        return button("trash", Trash2, m.move_to_trash());
      case "restore":
        return button("restore", RotateCcw, m.restore());
      case "download":
        return (
          only !== undefined && (
            <Button key={action} variant="ghost" asChild>
              <a
                href={originalUrl(only, "download")}
                download
                title={m.download()}
              >
                <Download aria-hidden />
                <span className={LABEL}>{m.download()}</span>
              </a>
            </Button>
          )
        );
      case "purge":
        return (
          <PurgeButton
            key={action}
            disabled={isBusy}
            take={() => {
              selection.stopRange();
              return [...selection.store.get().keys()];
            }}
            onConfirm={(ids) => run("purge", ids)}
          />
        );
    }
  };

  const addToAlbum = (
    <AddToAlbum
      open={isChoosingAlbum}
      onOpenChange={setIsChoosingAlbum}
      onChoose={async (album) => {
        setIsChoosingAlbum(false);
        // The selection stays (design/frontend-screens.md).
        if (await run("album_add", undefined, album.id)) {
          setAdded({ album, left: selection.store.get() });
        }
      }}
    />
  );
  const confirmation = (
    <ConfirmForever
      open={isAsking}
      onOpenChange={setIsAsking}
      count={asked?.ids.length ?? 0}
      action={m.delete_permanently()}
      returnFocus={asked?.returnTo}
      onConfirm={() => {
        if (asked) {
          run("purge", asked.ids).then(
            (isDone) => isDone && passFocus(asked.from, asked.next),
          );
        }
      }}
    />
  );
  if (!slot) {
    return (
      <>
        {confirmation}
        {addToAlbum}
      </>
    );
  }
  return (
    <>
      {confirmation}
      {addToAlbum}
      {createPortal(
        <>
          {selected.size > 0 && (
            <section
              aria-label={m.selection()}
              data-selection-bar
              className="absolute inset-0 flex items-center gap-1 bg-background px-2 md:px-4"
            >
              <Button
                ref={clearButton}
                variant="ghost"
                size="icon"
                aria-label={m.clear_selection()}
                title={m.clear_selection()}
                disabled={isBusy}
                onClick={() => selection.clear()}
              >
                <X aria-hidden />
              </Button>
              <p className="mr-auto truncate font-medium">
                {m.selected_count({ count: selected.size })}
              </p>
              {actions.map(actionButton)}
            </section>
          )}
          {/* Kept, so the alert is read as it comes; under the offline notice. */}
          <div
            role="alert"
            className="pointer-events-none absolute inset-x-0 top-[calc(100%+3.5rem)] flex justify-center px-4"
          >
            {failure?.left === selected && (
              <p className="rounded-full border bg-popover px-4 py-2 text-popover-foreground text-sm shadow-md">
                {errorMessage(failure.error)}
              </p>
            )}
            {added?.left === selected && (
              <AddedNotice
                album={added.album}
                onGone={() => setAdded(undefined)}
              />
            )}
          </div>
        </>,
        slot,
      )}
    </>
  );
}

/** Labels show from 1024 px; under it the sidebar is a rail and the room short. */
const LABEL = "max-lg:sr-only";

/** An action, with only its icon on narrow screens. */
function BarButton({
  Icon,
  label,
  ...props
}: ComponentProps<typeof Button> & { Icon: LucideIcon; label: string }) {
  return (
    <Button variant="ghost" title={label} {...props}>
      <Icon aria-hidden />
      <span className={LABEL}>{label}</span>
    </Button>
  );
}

/**
 * Deleting permanently asks first, with the count of what `take` gives as it
 * opens, which is what is then deleted.
 */
function PurgeButton({
  disabled,
  take,
  onConfirm,
}: {
  disabled: boolean;
  take: () => string[];
  onConfirm: (ids: readonly string[]) => void;
}) {
  const [ids, setIds] = useState<string[]>([]);
  return (
    <ConfirmForever
      count={ids.length}
      action={m.delete_permanently()}
      onOpenChange={(isOpen) => {
        if (isOpen) {
          setIds(take());
        }
      }}
      onConfirm={() => onConfirm(ids)}
    >
      <BarButton
        Icon={Trash2}
        label={m.delete_permanently()}
        disabled={disabled}
      />
    </ConfirmForever>
  );
}
