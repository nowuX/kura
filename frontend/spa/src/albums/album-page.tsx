import {
  type QueryClient,
  useMutation,
  useQueryClient,
  useSuspenseQuery,
} from "@tanstack/react-query";
import {
  getRouteApi,
  Link,
  notFound,
  Outlet,
  useRouter,
} from "@tanstack/react-router";
import {
  ArrowLeft,
  EllipsisVertical,
  ImagePlus,
  Pencil,
  Trash2,
} from "lucide-react";
import { useRef, useState } from "react";
import {
  albumHeaderOptions,
  albumHeaderQueryKey,
  deleteAlbumMutation,
  listAlbumsQueryKey,
  renameAlbumMutation,
} from "@/api/@tanstack/react-query.gen";
import type { AlbumHeader } from "@/api/types.gen";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { ApiError } from "@/errors/api-error";
import { errorMessage } from "@/errors/messages";
import { dayRangeLabel } from "@/grid/dates";
import { albumView } from "@/grid/month-query";
import { SelectionContext, useNewSelection } from "@/grid/selection";
import { SelectionBar } from "@/grid/selection-bar";
import { ViewGrid } from "@/grid/timeline";
import { m } from "@/paraglide/messages";
import { NotFound } from "@/screens/not-found";
import { DropTarget } from "@/uploads/drop-target";
import { Viewer } from "@/viewer/viewer";
import { AlbumNameForm } from "./name-form";

const route = getRouteApi("/shell/albums/$albumId");

/**
 * Loads an album's header before its page is drawn: an album the user cannot
 * see is not found (design/frontend.md).
 */
export async function loadAlbum(
  queryClient: QueryClient,
  id: string,
): Promise<void> {
  try {
    await queryClient.ensureQueryData(albumHeaderOptions({ path: { id } }));
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) {
      throw notFound();
    }
    throw error;
  }
}

/**
 * An album: its header, and the timeline's grid with its assets, archived
 * ones included (design/frontend-screens.md).
 */
export function AlbumPage() {
  const { albumId } = route.useParams();
  // Each album has its own selection.
  return <Album key={albumId} id={albumId} />;
}

/** The viewer of an album, whose arrows go through it only. */
export function AlbumViewer() {
  const { albumId } = route.useParams();
  return <Viewer view={albumView(albumId)} />;
}

function Album({ id }: { id: string }) {
  const view = albumView(id);
  const { uploads } = route.useRouteContext();
  const header = useSuspenseQuery(albumHeaderOptions({ path: { id } }));
  // Kept while the viewer opens over the grid, cleared on another view.
  const selection = useNewSelection(view);
  // Deleted meanwhile, from another device.
  if (header.error instanceof ApiError && header.error.status === 404) {
    return <NotFound />;
  }
  const { name, item_count, first_captured_at, last_captured_at } = header.data;
  return (
    <SelectionContext value={selection}>
      <div className="mb-2 flex flex-col gap-1">
        <Link
          to="/albums"
          className="flex w-fit items-center gap-1 rounded-md text-muted-foreground text-sm outline-none hover:text-foreground focus-visible:ring-3 focus-visible:ring-ring/50"
        >
          <ArrowLeft aria-hidden className="size-4" />
          {m.nav_albums()}
        </Link>
        <div className="flex min-h-9 items-center justify-between gap-2">
          <h1 className="mr-auto min-w-0 break-words font-medium text-lg">
            {name}
          </h1>
          <Button variant="outline" asChild>
            <Link
              to="/albums/$albumId/add"
              params={{ albumId: id }}
              state={{ isFromAlbum: true }}
              title={m.add_photos()}
            >
              <ImagePlus aria-hidden />
              <span className="max-sm:sr-only">{m.add_photos()}</span>
            </Link>
          </Button>
          <AlbumMenu album={header.data} />
        </div>
        <p className="text-muted-foreground text-sm">
          {m.album_items({ count: item_count })}
          {first_captured_at !== undefined &&
            last_captured_at !== undefined &&
            ` · ${dayRangeLabel(first_captured_at, last_captured_at)}`}
        </p>
      </div>
      <SelectionBar view={view} />
      <ViewGrid view={view} empty={m.album_empty()} />
      <DropTarget uploads={uploads} album={id} />
      {/* The viewer, over the grid, so "back" returns to the same place. */}
      <Outlet />
    </SelectionContext>
  );
}

/** Rename and Delete, each with its dialog. */
function AlbumMenu({ album }: { album: AlbumHeader }) {
  const [dialog, setDialog] = useState<"rename" | "delete">();
  const button = useRef<HTMLButtonElement>(null);
  const returnFocus = (event: Event) => {
    event.preventDefault();
    button.current?.focus({ preventScroll: true });
  };
  const close = (isOpen: boolean) => {
    if (!isOpen) {
      setDialog(undefined);
    }
  };
  return (
    <>
      {/* Not modal, so the dialog it opens takes the focus. */}
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild>
          <Button
            ref={button}
            variant="ghost"
            size="icon"
            aria-label={m.album_menu()}
            title={m.album_menu()}
          >
            <EllipsisVertical aria-hidden />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => setDialog("rename")}>
            <Pencil aria-hidden />
            {m.rename()}
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => setDialog("delete")}>
            <Trash2 aria-hidden />
            {m.delete_album()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <RenameAlbum
        album={album}
        open={dialog === "rename"}
        onOpenChange={close}
        onCloseAutoFocus={returnFocus}
      />
      <DeleteAlbum
        album={album}
        open={dialog === "delete"}
        onOpenChange={close}
        onCloseAutoFocus={returnFocus}
      />
    </>
  );
}

function RenameAlbum({
  album,
  open,
  onOpenChange,
  onCloseAutoFocus,
}: {
  album: AlbumHeader;
  open: boolean;
  onOpenChange: (isOpen: boolean) => void;
  onCloseAutoFocus: (event: Event) => void;
}) {
  const queryClient = useQueryClient();
  const rename = useMutation({
    ...renameAlbumMutation(),
    onSuccess: () => {
      // Renaming to the same name sends no event.
      queryClient.invalidateQueries({
        queryKey: albumHeaderQueryKey({ path: { id: album.id } }),
      });
      queryClient.invalidateQueries({ queryKey: listAlbumsQueryKey() });
    },
  });
  return (
    <Dialog
      open={open}
      onOpenChange={(isOpen) => {
        rename.reset();
        onOpenChange(isOpen);
      }}
    >
      <DialogContent
        aria-describedby={undefined}
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <DialogTitle>{m.rename_album()}</DialogTitle>
        <AlbumNameForm
          defaultValue={album.name}
          error={rename.error}
          submitLabel={m.save()}
          isDisabled={rename.isPending}
          onSubmit={(name) =>
            rename.mutate(
              { path: { id: album.id }, body: { name } },
              // Not if it was closed meanwhile: another may be open.
              { onSuccess: () => onOpenChange(false) },
            )
          }
        />
      </DialogContent>
    </Dialog>
  );
}

/** Asks first: the photos stay, only the album goes; then back to the list. */
function DeleteAlbum({
  album,
  open,
  onOpenChange,
  onCloseAutoFocus,
}: {
  album: AlbumHeader;
  open: boolean;
  onOpenChange: (isOpen: boolean) => void;
  onCloseAutoFocus: (event: Event) => void;
}) {
  const queryClient = useQueryClient();
  const router = useRouter();
  const remove = useMutation({
    ...deleteAlbumMutation(),
    onSuccess: async () => {
      // Left first, so the page never asks for the album it no longer has;
      // unless the user already did, or is leaving.
      if (
        router.matchRoute(
          { to: "/albums/$albumId", params: { albumId: album.id } },
          { fuzzy: true, pending: router.state.status === "pending" },
        )
      ) {
        await router.navigate({ to: "/albums", replace: true });
      }
      queryClient.removeQueries({
        queryKey: albumHeaderQueryKey({ path: { id: album.id } }),
      });
      queryClient.invalidateQueries({ queryKey: listAlbumsQueryKey() });
    },
  });
  return (
    <AlertDialog
      open={open}
      onOpenChange={(isOpen) => {
        remove.reset();
        onOpenChange(isOpen);
      }}
    >
      <AlertDialogContent onCloseAutoFocus={onCloseAutoFocus}>
        <AlertDialogTitle>
          {m.delete_album_confirm({ name: album.name })}
        </AlertDialogTitle>
        <AlertDialogDescription>
          {m.delete_album_detail()}
        </AlertDialogDescription>
        {remove.isError && (
          <p role="alert" className="text-destructive text-sm">
            {errorMessage(remove.error)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>{m.cancel()}</AlertDialogCancel>
          <Button
            variant="destructive"
            disabled={remove.isPending || remove.isSuccess}
            onClick={() => remove.mutate({ path: { id: album.id } })}
          >
            {m.delete_album()}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
