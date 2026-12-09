import {
  Archive,
  ArchiveRestore,
  BookMinus,
  BookPlus,
  Heart,
  type LucideIcon,
  RotateCcw,
  Trash2,
} from "lucide-react";
import {
  type ComponentProps,
  useEffect,
  useEffectEvent,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  AddedNotice,
  AddToAlbum,
  type ChosenAlbum,
} from "@/albums/add-to-album";
import type { BucketItem, BulkAction } from "@/api/types.gen";
import { ConfirmForever } from "@/components/confirm-forever";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { leavesView, runBulk } from "@/grid/bulk";
import { albumOf, type GridView } from "@/grid/month-query";
import { DIALOG, shortcutKey } from "@/lib/shortcuts";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";

/**
 * The open asset's actions, in the viewer's top bar (design/frontend-grid.md):
 * from the trash only restore and delete permanently, and in an album also
 * removing from it. An asset they take out of the view leaves the viewer as
 * any other does, with the event.
 */
export function ViewerActions({
  view,
  asset,
  toolbar,
  container,
  onLeave,
}: {
  view: GridView;
  asset: BucketItem;
  toolbar: HTMLElement;
  /** Over the viewer, for the dialog and the notice. */
  container: HTMLElement;
  /** Told of the asset an action took out of the view, before its event. */
  onLeave: (id: string) => void;
}) {
  const [isBusy, setIsBusy] = useState(false);
  /** Taken out of the view, still on screen until its event comes. */
  const [leaving, setLeaving] = useState<string>();
  /** Shown while its asset is the open one. */
  const [failure, setFailure] = useState<{ error: unknown; id: string }>();
  /** Shown while the asset added is the open one. */
  const [added, setAdded] = useState<{ album: ChosenAlbum; id: string }>();
  const [isChoosingAlbum, setIsChoosingAlbum] = useState(false);
  const album = albumOf(view);

  /**
   * Acts on `id`, in `inAlbum` for the album actions; tells whether it was
   * done.
   */
  const run = async (
    action: BulkAction,
    id = asset.id,
    inAlbum?: string,
  ): Promise<boolean> => {
    setIsBusy(true);
    setFailure(undefined);
    setAdded(undefined);
    try {
      await runBulk(
        [id],
        action,
        () => {
          if (leavesView(view, action)) {
            setLeaving(id);
            onLeave(id);
          }
        },
        inAlbum,
      );
      return true;
    } catch (error) {
      setFailure({ error, id });
      return false;
    } finally {
      setIsBusy(false);
    }
  };

  const isDisabled = isBusy || leaving === asset.id;
  /** The asset deleting forever asks about, and what had the focus then. */
  const [asked, setAsked] = useState<{
    id: string;
    returnTo: HTMLElement | null;
  }>();
  if (asked && asked.id !== asset.id) {
    // Another asset came: the question was about the one before.
    setAsked(undefined);
  }
  const ask = (isOpen: boolean, returnTo: HTMLElement | null = null) =>
    setAsked(isOpen ? { id: asset.id, returnTo } : undefined);

  // `Delete` does what the trash button does, and from the trash what the
  // delete one does, asking first.
  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    const isDialog = container.querySelector(DIALOG);
    if (shortcutKey(event) !== "delete" || isDialog || isDisabled) {
      return;
    }
    event.preventDefault();
    // Held, it would go on through the next ones.
    if (event.repeat) {
      return;
    }
    if (view === "trash") {
      const { activeElement } = document;
      ask(true, activeElement instanceof HTMLElement ? activeElement : null);
    } else {
      // Moving to the trash never asks: the trash is the undo.
      run("trash");
    }
  });
  useEffect(() => {
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);
  const actions =
    view === "trash" ? (
      <>
        <ActionButton
          Icon={RotateCcw}
          label={m.restore()}
          disabled={isDisabled}
          onClick={() => run("restore")}
        />
        <ConfirmForever
          count={1}
          action={m.delete_permanently()}
          container={container}
          // Only about the asset it asked about.
          open={asked?.id === asset.id}
          onOpenChange={(isOpen) => ask(isOpen)}
          returnFocus={asked?.returnTo}
          onConfirm={() => asked && run("purge", asked.id)}
        >
          <ActionButton
            Icon={Trash2}
            label={m.delete_permanently()}
            disabled={isDisabled}
          />
        </ConfirmForever>
      </>
    ) : (
      <>
        {/* Apart from moving to the trash, so the two are never confused. */}
        {album !== undefined && (
          <ActionButton
            Icon={BookMinus}
            label={m.remove_from_album()}
            disabled={isDisabled}
            onClick={() => run("album_remove", asset.id, album)}
          />
        )}
        <ActionButton
          Icon={Heart}
          label={m.favorite_toggle()}
          aria-pressed={asset.favorite}
          iconClassName={cn(asset.favorite && "fill-current")}
          disabled={isDisabled}
          onClick={() => run(asset.favorite ? "unfavorite" : "favorite")}
        />
        {asset.archived ? (
          <ActionButton
            Icon={ArchiveRestore}
            label={m.unarchive()}
            disabled={isDisabled}
            onClick={() => run("unarchive")}
          />
        ) : (
          <ActionButton
            Icon={Archive}
            label={m.archive()}
            disabled={isDisabled}
            onClick={() => run("archive")}
          />
        )}
        <ActionButton
          Icon={BookPlus}
          label={m.add_to_album()}
          disabled={isDisabled}
          onClick={() => setIsChoosingAlbum(true)}
        />
        <ActionButton
          Icon={Trash2}
          label={m.move_to_trash()}
          disabled={isDisabled}
          onClick={() => run("trash")}
        />
        <AddToAlbum
          open={isChoosingAlbum}
          onOpenChange={setIsChoosingAlbum}
          container={container}
          onChoose={async (chosen) => {
            setIsChoosingAlbum(false);
            const id = asset.id;
            if (await run("album_add", id, chosen.id)) {
              setAdded({ album: chosen, id });
            }
          }}
        />
      </>
    );

  return (
    <>
      {createPortal(actions, toolbar)}
      {createPortal(
        // Kept, so the alert is read as it comes; under the offline notice.
        <div
          role="alert"
          className="pointer-events-none fixed inset-x-0 top-28 z-10 flex justify-center px-4"
        >
          {failure?.id === asset.id && (
            <p className="rounded-full border bg-popover px-4 py-2 text-popover-foreground text-sm shadow-md">
              {errorMessage(failure.error)}
            </p>
          )}
          {added?.id === asset.id && (
            <AddedNotice
              album={added.album}
              onGone={() => setAdded(undefined)}
            />
          )}
        </div>,
        container,
      )}
    </>
  );
}

/** In the look of PhotoSwipe's own buttons, white over black. */
function ActionButton({
  Icon,
  label,
  iconClassName,
  ...props
}: ComponentProps<typeof Button> & {
  Icon: LucideIcon;
  label: string;
  iconClassName?: string;
}) {
  return (
    <Button
      variant="ghost"
      size="icon"
      aria-label={label}
      title={label}
      className="size-12 text-white hover:bg-transparent hover:text-white focus-visible:ring-white/50 aria-expanded:bg-transparent aria-expanded:text-white dark:hover:bg-transparent [&_svg:not([class*='size-'])]:size-6"
      {...props}
    >
      <Icon aria-hidden className={iconClassName} />
    </Button>
  );
}
