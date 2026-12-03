import { Hourglass, ImageOff, Play } from "lucide-react";
import { memo, useMemo, useState } from "react";
import { thumbHashToDataURL } from "thumbhash";
import type { Asset } from "@/api/types.gen";
import { mediaUrl } from "@/lib/media";
import { useStore } from "@/lib/store";
import { connection } from "@/live/connection";
import { m } from "@/paraglide/messages";
import { durationLabel, momentLabel } from "./dates";

/** Fills its cell, which has the shape of the asset. */
export const Thumbnail = memo(function Thumbnail({ asset }: { asset: Asset }) {
  const { state, thumbhash } = asset;
  const blur = useMemo(() => thumbhash && blurUrl(thumbhash), [thumbhash]);
  return (
    <div
      className="relative size-full overflow-hidden bg-muted bg-size-[100%_100%]"
      style={blur ? { backgroundImage: `url(${blur})` } : undefined}
    >
      {state === "ready" ? (
        <ThumbnailImage key={asset.v} asset={asset} />
      ) : (
        <Placeholder state={state} />
      )}
      {asset.type === "video" && <VideoBadge duration={asset.duration} />}
    </div>
  );
});

/** Marks a video, with its duration when known. */
function VideoBadge({ duration }: { duration: number | undefined }) {
  return (
    <span className="absolute top-1 right-1 flex items-center gap-0.5 rounded-sm bg-black/60 px-1 py-0.5 font-medium text-white text-xs tabular-nums">
      <Play aria-hidden className="size-3 fill-current" />
      {duration !== undefined && durationLabel(duration)}
    </span>
  );
}

/** What an asset is called on screen. */
export function assetLabel({ type, captured_at }: Asset): string {
  const date = momentLabel(captured_at);
  return type === "video" ? m.video_label({ date }) : m.photo_label({ date });
}

/** The ThumbHash shows through until the image loads, or if it never does. */
function ThumbnailImage({ asset }: { asset: Asset }) {
  const { opens } = useStore(connection);
  const [failedAt, setFailedAt] = useState<number>();
  const label = assetLabel(asset);
  // Tried again when the connection returns.
  if (failedAt === opens) {
    return <div role="img" aria-label={label} className="size-full" />;
  }
  return (
    <img
      src={mediaUrl(asset.id, "thumb", asset.v)}
      alt={label}
      decoding="async"
      draggable={false}
      // The alternative text is not drawn over the ThumbHash.
      className="size-full text-transparent"
      onError={() => setFailedAt(opens)}
    />
  );
}

/** In place of an asset with no thumbnail. */
export function Placeholder({ state }: { state: "processing" | "failed" }) {
  const [Icon, label] =
    state === "processing"
      ? [Hourglass, m.processing()]
      : [ImageOff, m.processing_failed()];
  return (
    <div
      role="img"
      aria-label={label}
      title={label}
      className="flex size-full [container-type:size] overflow-hidden flex-col items-center justify-center gap-2 text-center text-muted-foreground text-xs"
    >
      <Icon aria-hidden className="size-6 max-h-full shrink-0" />
      <span className="hidden px-2 [@container(min-width:6rem)_and_(min-height:5rem)]:block">
        {label}
      </span>
    </div>
  );
}

function blurUrl(thumbhash: string): string | undefined {
  try {
    const bytes = Uint8Array.from(atob(thumbhash), (c) => c.charCodeAt(0));
    return thumbHashToDataURL(bytes);
  } catch {
    // Not a ThumbHash: the plain background stays.
    return undefined;
  }
}
