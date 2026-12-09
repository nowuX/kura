import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Images } from "lucide-react";
import { useState } from "react";
import { listAlbumsOptions } from "@/api/@tanstack/react-query.gen";
import type { AlbumItem } from "@/api/types.gen";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";
import { dayRangeLabel } from "@/grid/dates";
import { mediaUrl } from "@/lib/media";
import { useStore } from "@/lib/store";
import { connection } from "@/live/connection";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { CreateAlbum } from "./create-album";

/** Stands for the action's name inside the empty state's hint. */
const ACTION = "\u{E000}";

/**
 * The user's albums, as cards in the server's order, last changed first
 * (design/frontend-screens.md).
 */
export function AlbumList() {
  return (
    <>
      <div className="mb-4 flex min-h-9 flex-wrap items-center justify-between gap-2">
        <h1 className="font-medium text-lg">{m.nav_albums()}</h1>
        <CreateAlbum />
      </div>
      <Albums />
    </>
  );
}

function Albums() {
  const albums = useQuery(listAlbumsOptions());
  if (albums.isPending) {
    return <Loading />;
  }
  if (albums.data === undefined) {
    return (
      <Centered>
        <ErrorNotice error={albums.error} onRetry={() => albums.refetch()} />
      </Centered>
    );
  }
  if (albums.data.items.length === 0) {
    const [before, after] = m.albums_hint({ action: ACTION }).split(ACTION);
    return (
      <Centered>
        <p className="font-medium">{m.albums_empty()}</p>
        <p className="text-muted-foreground text-sm">
          {before}
          <em>{m.add_to_album()}</em>
          {after}
        </p>
      </Centered>
    );
  }
  return (
    <ul className="grid grid-cols-2 gap-x-3 gap-y-4 sm:grid-cols-[repeat(auto-fill,minmax(11rem,1fr))]">
      {albums.data.items.map((album) => (
        <li key={album.id}>
          <AlbumCard album={album} />
        </li>
      ))}
    </ul>
  );
}

/** Opens its album. */
function AlbumCard({ album }: { album: AlbumItem }) {
  const { id, name, item_count, first_captured_at, last_captured_at } = album;
  return (
    <Link
      to="/albums/$albumId"
      params={{ albumId: id }}
      className="grid min-w-0 gap-1.5 rounded-lg outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <Cover album={album} />
      <div className="min-w-0">
        <h2 className="truncate font-medium text-sm" title={name}>
          {name}
        </h2>
        <p className="truncate text-muted-foreground text-xs">
          {m.album_items({ count: item_count })}
          {first_captured_at !== undefined &&
            last_captured_at !== undefined &&
            ` · ${dayRangeLabel(first_captured_at, last_captured_at)}`}
        </p>
      </div>
    </Link>
  );
}

/**
 * The cover cropped to a square, the one exception to "never cropped"; a
 * placeholder without one, or while it cannot be loaded.
 */
export function Cover({ album: { cover } }: { album: AlbumItem }) {
  const { opens } = useStore(connection);
  const [failedAt, setFailedAt] = useState<string>();
  const src = cover && mediaUrl(cover.asset_id, "thumb", cover.v);
  // Tried again when the connection returns, or for a new cover.
  const hasFailed = failedAt === `${opens} ${src}`;
  return (
    <div className="flex aspect-square items-center justify-center overflow-hidden rounded-lg bg-muted text-muted-foreground">
      {src === undefined || hasFailed ? (
        <Images aria-hidden className="size-8" />
      ) : (
        <img
          src={src}
          alt=""
          decoding="async"
          draggable={false}
          className="size-full object-cover"
          onError={() => setFailedAt(`${opens} ${src}`)}
        />
      )}
    </div>
  );
}
