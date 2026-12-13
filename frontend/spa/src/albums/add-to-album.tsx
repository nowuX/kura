import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Plus } from "lucide-react";
import {
  type RefObject,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
} from "react";
import {
  createAlbumMutation,
  listAlbumsOptions,
  listAlbumsQueryKey,
} from "@/api/@tanstack/react-query.gen";
import type { AlbumItem } from "@/api/types.gen";
import { ErrorNotice } from "@/components/error-notice";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { errorMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { Cover } from "./album-list";

/** An album to add to: one chosen, or just created. */
export interface ChosenAlbum {
  id: string;
  name: string;
}

/**
 * Chooses the album to add to (design/frontend-screens.md): the user's albums
 * under a field that filters them, and a name no album has creates one. It
 * adds nothing itself: `onChoose` does.
 */
export function AddToAlbum({
  open,
  onOpenChange,
  container,
  returnFocus,
  onChoose,
}: {
  open: boolean;
  onOpenChange: (isOpen: boolean) => void;
  /** Where it goes instead of the body, such as over the viewer. */
  container?: HTMLElement;
  /** The button that opened it, which takes the focus back. */
  returnFocus: RefObject<HTMLButtonElement | null>;
  onChoose: (album: ChosenAlbum) => void;
}) {
  const mustReturnFocus = useRef(false);
  const passFocus = () => {
    const button = returnFocus.current;
    // Disabled while the assets are added: it takes the focus after.
    if (!mustReturnFocus.current || !button || button.disabled) {
      return;
    }
    mustReturnFocus.current = false;
    // Unless it went elsewhere meanwhile.
    if (document.activeElement === document.body) {
      button.focus({ preventScroll: true });
    }
  };
  useEffect(passFocus);
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        container={container}
        aria-describedby={undefined}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          mustReturnFocus.current = true;
          passFocus();
        }}
        className="max-h-[calc(100dvh-2rem)] grid-rows-[auto_auto_minmax(0,1fr)_auto]"
      >
        <DialogTitle>{m.add_to_album()}</DialogTitle>
        {/* Mounted while open: each opening starts with an empty field. */}
        <Choice onChoose={onChoose} />
        <DialogFooter>
          <DialogClose>{m.cancel()}</DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function Choice({ onChoose }: { onChoose: (album: ChosenAlbum) => void }) {
  const queryClient = useQueryClient();
  const albums = useQuery(listAlbumsOptions());
  const [text, setText] = useState("");
  const create = useMutation({
    ...createAlbumMutation(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listAlbumsQueryKey() });
    },
  });
  const typed = text.trim();
  const items = albums.data?.items ?? [];
  const shown = items.filter((album) => matches(album.name, typed));
  // The server decides: a name it folds differently still answers taken.
  const same = items.find((album) => key(album.name) === key(typed));
  const canCreate =
    albums.data !== undefined && typed !== "" && same === undefined;
  const createTyped = () =>
    // `api` trims it, and refuses what trimming here would hide.
    create.mutate(
      { body: { name: text } },
      // Not once the dialog is closed, unlike the one above.
      { onSuccess: ({ id, name }) => onChoose({ id, name }) },
    );
  return (
    <>
      <form
        className="grid gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          if (create.isPending) {
            return;
          }
          if (same) {
            onChoose(same);
          } else if (canCreate) {
            createTyped();
          }
        }}
      >
        <Input
          aria-label={m.album_search()}
          placeholder={m.album_search()}
          value={text}
          readOnly={create.isPending}
          onChange={(event) => {
            setText(event.target.value);
            create.reset();
          }}
          autoComplete="off"
          autoFocus
        />
        {create.isError && (
          <p role="alert" className="text-destructive text-sm">
            {errorMessage(create.error)}
          </p>
        )}
      </form>
      <div className="-mx-2 min-h-0 overflow-y-auto px-2">
        {canCreate && (
          <button
            type="button"
            disabled={create.isPending}
            onClick={createTyped}
            className={OPTION}
          >
            <span className="flex size-10 shrink-0 items-center justify-center rounded-md bg-muted">
              <Plus aria-hidden className="size-5" />
            </span>
            <span className="min-w-0 truncate">
              {m.create_album_named({ name: typed })}
            </span>
          </button>
        )}
        {albums.isPending ? (
          <Loading />
        ) : albums.data === undefined ? (
          <ErrorNotice error={albums.error} onRetry={() => albums.refetch()} />
        ) : items.length === 0 ? (
          !canCreate && (
            <p className="py-2 text-muted-foreground text-sm">
              {m.add_to_album_first()}
            </p>
          )
        ) : (
          <ul aria-label={m.nav_albums()}>
            {shown.map((album) => (
              <li key={album.id}>
                <AlbumOption
                  album={album}
                  disabled={create.isPending}
                  onChoose={onChoose}
                />
              </li>
            ))}
          </ul>
        )}
      </div>
    </>
  );
}

const OPTION =
  "flex w-full items-center gap-3 rounded-lg p-1.5 text-left text-sm outline-none hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50";

function AlbumOption({
  album,
  disabled,
  onChoose,
}: {
  album: AlbumItem;
  disabled: boolean;
  onChoose: (album: ChosenAlbum) => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={() => onChoose(album)}
      className={OPTION}
    >
      <span className="size-10 shrink-0 [&>div]:rounded-md [&_svg]:size-5">
        <Cover album={album} />
      </span>
      <span className="grid min-w-0">
        <span className="truncate font-medium">{album.name}</span>
        <span className="text-muted-foreground text-xs">
          {m.album_items({ count: album.item_count })}
        </span>
      </span>
    </button>
  );
}

/** How the field compares names: NFC, ignoring case, the same in any locale. */
function key(name: string): string {
  return name.normalize("NFC").toLowerCase();
}

function matches(name: string, typed: string): boolean {
  return key(name).includes(key(typed));
}

/** How long the notice of an addition stays, unless held. */
const NOTICE_MS = 5000;

/**
 * Says the assets were added, and opens the album; `onGone` after a few
 * seconds, which wait while the pointer or the focus is on it, since it
 * covers the grid.
 */
export function AddedNotice({
  album,
  onGone,
}: {
  album: ChosenAlbum;
  onGone: () => void;
}) {
  const [isPointed, setIsPointed] = useState(false);
  const [isFocused, setIsFocused] = useState(false);
  const isHeld = isPointed || isFocused;
  const go = useEffectEvent(onGone);
  useEffect(() => {
    if (isHeld) {
      return;
    }
    const timer = setTimeout(go, NOTICE_MS);
    return () => clearTimeout(timer);
  }, [isHeld]);
  return (
    <Link
      to="/albums/$albumId"
      params={{ albumId: album.id }}
      onPointerEnter={() => setIsPointed(true)}
      onPointerLeave={() => setIsPointed(false)}
      onFocus={() => setIsFocused(true)}
      onBlur={() => setIsFocused(false)}
      className="pointer-events-auto rounded-full border bg-popover px-4 py-2 text-popover-foreground text-sm underline-offset-4 shadow-md outline-none hover:underline focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      {m.added_to_album({ name: album.name })}
    </Link>
  );
}
