import { Download, VideoOff } from "lucide-react";
import { createRoot, type Root } from "react-dom/client";
import type { Asset } from "@/api/types.gen";
import { Button } from "@/components/ui/button";
import { assetLabel } from "@/grid/thumbnail";
import { mediaUrl, originalUrl } from "@/lib/media";
import { m } from "@/paraglide/messages";
import type { SoundPreference } from "@/preferences/sound";

/** The band at the bottom of a video where its controls are, at most. */
const CONTROLS_HEIGHT = 64;

/** The player of a video slide. */
export interface VideoSlide {
  /** What PhotoSwipe places and sizes. */
  element: HTMLDivElement;
  /** Its slide came on screen. */
  play(): void;
  /** Its slide left the screen. */
  pause(): void;
  /** The browser could not play it. */
  hasFailed(): boolean;
  /** A pointer pressed there is for the player's controls, not for a swipe. */
  isOnControls(event: PointerEvent): boolean;
  /** Stops it and its download for good. */
  destroy(): void;
}

/**
 * Plays the original of `asset` with its preview as the poster, and says so
 * when the browser cannot play it. The sound comes from the last video.
 */
export function createVideoSlide(
  asset: Asset,
  poster: Promise<string>,
  sound: SoundPreference,
  /** Whether a video it cannot play offers its download. */
  canDownload: boolean,
): VideoSlide {
  const element = document.createElement("div");
  // What is behind is black, whatever the theme.
  element.className = "pswp__content dark bg-transparent";
  const video = document.createElement("video");
  video.className = "size-full bg-size-[100%_100%]";
  // Until the poster loads.
  video.style.backgroundImage = `url("${mediaUrl(asset.id, "thumb", asset.v)}")`;
  video.controls = true;
  video.playsInline = true;
  video.preload = "metadata";
  video.setAttribute("aria-label", assetLabel(asset));
  element.append(video);

  let root: Root | undefined;
  let isDestroyed = false;

  const fail = () => {
    stop();
    root = createRoot(element);
    root.render(<Unplayable assetId={asset.id} canDownload={canDownload} />);
  };
  // With a codec it cannot decode next to one it can, such as HEVC with AAC,
  // the browser plays the sound alone.
  const checkPicture = () => {
    if (video.videoWidth === 0 || video.videoHeight === 0) {
      fail();
    }
  };
  const keepSound = () =>
    sound.set({ volume: video.volume, isMuted: video.muted });
  const stop = () => {
    video.removeEventListener("error", fail);
    video.removeEventListener("loadedmetadata", checkPicture);
    video.removeEventListener("volumechange", keepSound);
    // Ends its download too.
    video.removeAttribute("src");
    video.load();
    video.remove();
  };

  video.addEventListener("error", fail);
  video.addEventListener("loadedmetadata", checkPicture);
  video.addEventListener("volumechange", keepSound);
  video.src = originalUrl(asset.id, "inline");
  poster.then(
    (url) => {
      if (!(root || isDestroyed)) {
        video.poster = url;
      }
    },
    // The thumbnail stays.
    () => undefined,
  );

  return {
    element,
    play() {
      if (root || isDestroyed) {
        return;
      }
      const { volume, isMuted } = sound.get();
      // Only a change is told, and stored.
      if (video.volume !== volume) {
        video.volume = volume;
      }
      if (video.muted !== isMuted) {
        video.muted = isMuted;
      }
      // Refused autoplay leaves the play button; an unplayable codec also
      // fires `error`.
      video.play().catch(() => undefined);
    },
    pause() {
      video.pause();
    },
    hasFailed: () => root !== undefined,
    isOnControls(event) {
      const { target, clientY } = event;
      if (target instanceof Element && target.closest("a, button")) {
        return true;
      }
      return (
        target === video &&
        clientY > video.getBoundingClientRect().bottom - CONTROLS_HEIGHT
      );
    },
    destroy() {
      if (isDestroyed) {
        return;
      }
      isDestroyed = true;
      stop();
      const shown = root;
      // React may be drawing now.
      queueMicrotask(() => shown?.unmount());
    },
  };
}

/** In place of a video the browser cannot play. */
function Unplayable({
  assetId,
  canDownload,
}: {
  assetId: string;
  canDownload: boolean;
}) {
  return (
    <div className="absolute top-1/2 left-1/2 flex w-max max-w-[90vw] -translate-x-1/2 -translate-y-1/2 flex-col items-center gap-3 text-center text-muted-foreground text-sm">
      <VideoOff aria-hidden className="size-8" />
      <p>{m.video_unplayable()}</p>
      {canDownload && (
        <Button asChild variant="outline">
          <a href={originalUrl(assetId, "download")} download>
            <Download aria-hidden />
            {m.download()}
          </a>
        </Button>
      )}
    </div>
  );
}
