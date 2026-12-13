import { useSuspenseQuery } from "@tanstack/react-query";
import { getRouteApi, useRouter } from "@tanstack/react-router";
import { Check, X } from "lucide-react";
import { useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { albumHeaderOptions } from "@/api/@tanstack/react-query.gen";
import { ErrorPill } from "@/components/error-pill";
import { Button } from "@/components/ui/button";
import { ApiError } from "@/errors/api-error";
import { runBulk } from "@/grid/bulk";
import {
  type Selected,
  SelectionContext,
  useNewSelection,
  useSelection,
} from "@/grid/selection";
import { ViewGrid } from "@/grid/timeline";
import { isDialogOpen, shortcutKey } from "@/lib/shortcuts";
import { useStore } from "@/lib/store";
import { m } from "@/paraglide/messages";
import { NotFound } from "@/screens/not-found";
import { HeaderSlot } from "@/shell/header-slot";
import { DropTarget } from "@/uploads/drop-target";

const route = getRouteApi("/shell/albums/$albumId/add");

declare module "@tanstack/react-router" {
  interface HistoryState {
    /** "Add photos" was opened from its album, one step back. */
    isFromAlbum?: boolean;
  }
}

/**
 * "Add photos": the timeline in selection mode, whose selection goes into the
 * album (design/frontend-screens.md).
 */
export function AddPhotos() {
  const { albumId } = route.useParams();
  return <Picker key={albumId} id={albumId} />;
}

function Picker({ id }: { id: string }) {
  const header = useSuspenseQuery(albumHeaderOptions({ path: { id } }));
  const { uploads } = route.useRouteContext();
  const selection = useNewSelection("timeline", "pick");
  // Deleted meanwhile, from another device.
  if (header.error instanceof ApiError && header.error.status === 404) {
    return <NotFound />;
  }
  return (
    <SelectionContext value={selection}>
      <PickBar id={id} name={header.data.name} />
      <ViewGrid view="timeline" empty={m.no_photos()} />
      {/* Dropped files go into the album, as on its page. */}
      <DropTarget uploads={uploads} album={id} />
    </SelectionContext>
  );
}

/** Over the top bar: what it adds to, the count, Cancel and Add. */
function PickBar({ id, name }: { id: string; name: string }) {
  const router = useRouter();
  const slot = useContext(HeaderSlot);
  const selection = useSelection();
  const selected = useStore(selection.store);
  const [isBusy, setIsBusy] = useState(false);
  const isMounted = useRef(false);
  useEffect(() => {
    isMounted.current = true;
    return () => {
      isMounted.current = false;
    };
  }, []);
  /** Shown while the selection is the one left when it failed. */
  const [failure, setFailure] = useState<{ error: unknown; left: Selected }>();

  /** Back to the album, which "Add photos" was opened from if it says so. */
  const back = () => {
    if (router.state.location.state.isFromAlbum) {
      router.history.back();
    } else {
      router.navigate({
        to: "/albums/$albumId",
        params: { albumId: id },
        replace: true,
      });
    }
  };

  const add = async () => {
    selection.stopRange();
    setIsBusy(true);
    setFailure(undefined);
    try {
      // Each batch done leaves the selection, so a retry sends the rest.
      await runBulk(
        [...selection.store.get().keys()],
        "album_add",
        (batch) => selection.deselect(batch),
        id,
      );
      // Not once the user left, or is leaving, for another screen.
      if (isMounted.current && router.state.status === "idle") {
        back();
      }
    } catch (error) {
      setFailure({ error, left: selection.store.get() });
    } finally {
      setIsBusy(false);
    }
  };

  const onKeyDown = useEffectEvent((event: KeyboardEvent) => {
    if (shortcutKey(event) === "escape" && !isDialogOpen() && !isBusy) {
      event.preventDefault();
      back();
    }
  });
  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  if (!slot) {
    return null;
  }
  return createPortal(
    <>
      <section
        aria-label={m.selection()}
        data-selection-bar
        className="absolute inset-0 flex items-center gap-2 bg-background px-2 md:px-4"
      >
        <Button
          variant="ghost"
          size="icon"
          aria-label={m.cancel()}
          title={m.cancel()}
          disabled={isBusy}
          onClick={back}
        >
          <X aria-hidden />
        </Button>
        <div className="mr-auto grid min-w-0">
          <h1 className="truncate font-medium">
            {m.add_to_album_named({ name })}
          </h1>
          <p className="truncate text-muted-foreground text-sm">
            {m.selected_count({ count: selected.size })}
          </p>
        </div>
        <Button disabled={isBusy || selected.size === 0} onClick={add}>
          <Check aria-hidden />
          {m.add()}
        </Button>
      </section>
      {/* Kept, so the alert is read as it comes; under the offline notice. */}
      <div
        role="alert"
        className="pointer-events-none absolute inset-x-0 top-[calc(100%+3.5rem)] flex justify-center px-4"
      >
        {failure?.left === selected && <ErrorPill error={failure.error} />}
      </div>
    </>,
    slot,
  );
}
