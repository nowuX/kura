import "photoswipe/style.css";
import PhotoSwipe, {
  type ItemHolder,
  type SlideData,
  type ZoomLevelOption,
} from "photoswipe";
import { createRoot, type Root } from "react-dom/client";
import type { Asset } from "@/api/types.gen";
import { assetLabel, Placeholder } from "@/grid/thumbnail";
import { mediaUrl, originalUrl } from "@/lib/media";
import { DIALOG, shortcutKey } from "@/lib/shortcuts";
import { m } from "@/paraglide/messages";
import { soundPreference } from "@/preferences/sound";
import { createVideoSlide, type VideoSlide } from "./video";

/** The long side of a preview (design/derived-images.md). */
const PREVIEW_SIZE = 2048;

/**
 * Larger than any window: PhotoSwipe never enlarges a slide, so its size only
 * gives its shape, and it fills the window.
 */
const FILL_SIZE = 16_384;

/** How much every photo can be enlarged, at least. */
const MIN_ZOOM = 2;

const HIDE_MS = 200;

type Content = NonNullable<ItemHolder["slide"]>["content"];
type ZoomLevel = Parameters<
  Extract<ZoomLevelOption, (...args: never) => unknown>
>[0];

const SCROLL_KEYS = new Set([" ", "PageUp", "PageDown", "Home", "End"]);

/** An arrow to the left, in the size of PhotoSwipe's icons. */
const BACK_ICON =
  '<path d="M24 15H11.83l5.59-5.59L16 8l-8 8 8 8 1.41-1.41L11.83 17H24v-2z" id="pswp__icn-back"/>';

/** PhotoSwipe's download icon, from its documentation. */
const DOWNLOAD_ICON =
  '<path d="M20.5 14.3 17.1 18V10h-2.2v7.9l-3.4-3.6L10 16l6 6.1 6-6.1ZM23 23H9v2h14Z" id="pswp__icn-download"/>';

export interface Lightbox<A extends Asset = Asset> {
  /**
   * The assets to go through, which include the one on screen or are ignored;
   * with `assetId`, the one to show instead, when the one on screen is gone.
   */
  update(assets: readonly A[], assetId?: string): void;
  /** Where the actions go, in the top bar, at the left of the download. */
  toolbar: HTMLElement | undefined;
  /** The whole viewer, where its dialogs and notices go to stay over it. */
  element: HTMLElement | undefined;
  /** Tries again the previews and the videos that failed. */
  retry(): void;
  /** Leaves nothing on screen at once; `onClose` is not called. */
  destroy(): void;
}

/** Shows one of `assets` full screen, over everything else. */
export function openLightbox<A extends Asset>({
  assets: initial,
  assetId,
  canDownload,
  previewUrl,
  onShow,
  onClose,
  returnFocus,
}: {
  assets: readonly A[];
  assetId: string;
  /** Whether it has the download button. */
  canDownload: boolean;
  previewUrl: (asset: Asset) => Promise<string>;
  /** Told each asset that comes on screen after the first. */
  onShow: (asset: A) => void;
  /** The user closed it. */
  onClose: () => void;
  /** What takes the focus as it goes; what had it before by default. */
  returnFocus?: () => HTMLElement | null;
}): Lightbox<A> {
  let assets = initial;
  let shownId = assetId;
  let toolbar: HTMLElement | undefined;
  const placeholders = new Map<Content, Root>();
  const videos = new Map<Content, VideoSlide>();
  const focused = document.activeElement;

  const removeContent = (content: Content) => {
    const root = placeholders.get(content);
    placeholders.delete(content);
    // React may be drawing now.
    queueMicrotask(() => root?.unmount());
    videos.get(content)?.destroy();
    videos.delete(content);
  };
  const hasFailed = (content: Content) =>
    content.isError() || videos.get(content)?.hasFailed() === true;

  const pswp = new PhotoSwipe({
    index: assets.findIndex(({ id }) => id === assetId),
    loop: false,
    bgOpacity: 1,
    showHideAnimationType: "fade",
    showAnimationDuration: 0,
    hideAnimationDuration: HIDE_MS,
    secondaryZoomLevel: (levels) =>
      Math.max(
        Math.min(previewLevel(levels), levels.fit * 3),
        levels.fit * MIN_ZOOM,
      ),
    maxZoomLevel: (levels) =>
      Math.max(previewLevel(levels), levels.fit * MIN_ZOOM),
    // Only the back button, `Esc` and the browser's back close it.
    bgClickAction: false,
    imageClickAction: "zoom",
    close: false,
    counter: false,
    // It would scroll the page to what it focuses.
    returnFocus: false,
    zoomTitle: m.zoom(),
    arrowPrevTitle: m.previous_photo(),
    arrowNextTitle: m.next_photo(),
    errorMsg: m.preview_failed(),
  });

  pswp.addFilter("numItems", () => assets.length);
  pswp.addFilter("itemData", (_, index) => slideData(assets[index]));
  pswp.addFilter("placeholderSrc", (_, { data }) =>
    mediaUrl(assetOf(data).id, "thumb", assetOf(data).v),
  );

  pswp.on("contentLoad", (event) => {
    const { content } = event;
    const asset = assetOf(content.data);
    const { state } = asset;
    if (state === "ready" && asset.type === "video") {
      event.preventDefault();
      const video = createVideoSlide(
        asset,
        previewUrl(asset),
        soundPreference,
        canDownload,
      );
      videos.set(content, video);
      content.element = video.element;
    } else if (state !== "ready") {
      event.preventDefault();
      const element = document.createElement("div");
      // What is behind is black, whatever the theme.
      element.className = "pswp__content dark bg-transparent";
      const root = createRoot(element);
      root.render(<Placeholder state={state} />);
      placeholders.set(content, root);
      content.element = element;
    }
  });
  pswp.on("contentDestroy", ({ content }) => removeContent(content));
  pswp.on("contentActivate", ({ content }) => videos.get(content)?.play());
  pswp.on("contentDeactivate", ({ content }) => videos.get(content)?.pause());
  pswp.on("pointerDown", (event) => {
    const content = pswp.currSlide?.content;
    const video = content && videos.get(content);
    if (video?.isOnControls(event.originalEvent)) {
      // Its controls take it, not a swipe.
      event.preventDefault();
    }
  });
  // A video takes the focus and the clicks on its picture.
  pswp.addFilter(
    "preventPointerEvent",
    (prevent, event, type) =>
      prevent && !(type === "down" && event.target instanceof HTMLVideoElement),
  );
  pswp.on("tapAction", (event) => {
    // A tap on a video is for it: the buttons stay.
    if (event.originalEvent.target instanceof HTMLVideoElement) {
      event.preventDefault();
    }
  });
  pswp.on("contentLoadImage", (event) => {
    event.preventDefault();
    loadPreview(event.content, previewUrl);
  });

  pswp.on("change", () => {
    const asset = assets[pswp.currIndex];
    if (asset && asset.id !== shownId) {
      shownId = asset.id;
      onShow(asset);
    }
  });
  // The web handles every key (design/frontend-grid.md): PhotoSwipe none.
  pswp.on("keydown", (event) => {
    event.preventDefault();
    const { originalEvent } = event;
    const { key, target } = originalEvent;
    // A dialog over it takes its own keys, `Esc` included, which may have
    // closed it already.
    const from = target instanceof Element ? target.closest(DIALOG) : null;
    // The viewer is itself a modal dialog: one over it is inside it.
    const isFromDialog = from !== null && from !== pswp.element;
    if (isFromDialog || pswp.element?.querySelector(DIALOG)) {
      return;
    }
    switch (shortcutKey(originalEvent)) {
      case "arrowleft":
        originalEvent.preventDefault();
        pswp.prev();
        return;
      case "arrowright":
        originalEvent.preventDefault();
        pswp.next();
        return;
      case "arrowup":
      case "arrowdown":
        // The page behind stays where it is.
        originalEvent.preventDefault();
        return;
      case "escape":
        originalEvent.preventDefault();
        pswp.close();
        return;
    }
    const { ctrlKey, metaKey, altKey } = originalEvent;
    const isBrowsers = ctrlKey || metaKey || altKey;
    const isPress =
      key === " " &&
      (target instanceof HTMLButtonElement ||
        target instanceof HTMLVideoElement);
    // The page behind stays where it is.
    if (SCROLL_KEYS.has(key) && !isPress && !isBrowsers) {
      originalEvent.preventDefault();
    }
  });
  pswp.on("close", () => {
    for (const video of videos.values()) {
      video.pause();
    }
    onClose();
  });
  pswp.on("destroy", () => {
    for (const content of [...placeholders.keys(), ...videos.keys()]) {
      removeContent(content);
    }
    const { activeElement, body } = document;
    const hadFocus =
      activeElement === body || pswp.element?.contains(activeElement);
    const returnTo = returnFocus ? returnFocus() : focused;
    if (hadFocus && returnTo instanceof HTMLElement) {
      returnTo.focus({ preventScroll: true });
    }
  });

  pswp.on("uiRegister", () => {
    pswp.ui?.registerElement({
      name: "back",
      title: m.close(),
      order: 1,
      isButton: true,
      html: {
        isCustomSVG: true,
        inner: BACK_ICON,
        outlineID: "pswp__icn-back",
      },
      onClick: "close",
      // At the left, the actions at the right.
      onInit: (element) => element.style.setProperty("margin-right", "auto"),
    });
    pswp.ui?.registerElement({
      name: "actions",
      order: 7,
      isButton: false,
      html: "",
      onInit: (element) => {
        element.classList.add("flex", "items-center");
        toolbar = element;
      },
    });
    if (!canDownload) {
      return;
    }
    pswp.ui?.registerElement({
      name: "download",
      title: m.download(),
      order: 8,
      isButton: true,
      tagName: "a",
      html: {
        isCustomSVG: true,
        inner: DOWNLOAD_ICON,
        outlineID: "pswp__icn-download",
      },
      onInit: (element) => {
        element.setAttribute("download", "");
        // Even of one that failed to be processed: its original is there.
        pswp.on("change", () => {
          const asset = assets[pswp.currIndex];
          if (asset) {
            element.setAttribute("href", originalUrl(asset.id, "download"));
          }
        });
      },
    });
  });

  pswp.on("afterInit", () => {
    const { element, scrollWrap, mainScroll } = pswp;
    element?.setAttribute("aria-label", m.viewer());
    element?.setAttribute("aria-modal", "true");
    // Under the notices.
    element?.style.setProperty("--pswp-root-z-index", "30");
    // Words of its own, in English.
    scrollWrap?.removeAttribute("aria-roledescription");
    for (const { el } of mainScroll.itemHolders) {
      el.removeAttribute("aria-roledescription");
    }
  });
  pswp.init();

  return {
    get toolbar() {
      return toolbar;
    },
    get element() {
      return pswp.element;
    },
    update(next, assetId) {
      const { contentLoader, mainScroll } = pswp;
      const indexes = new Map(next.map(({ id }, index) => [id, index]));
      const index = indexes.get(assetId ?? shownId);
      if (index === undefined || pswp.isDestroying) {
        return;
      }
      shownId = assetId ?? shownId;
      assets = next;
      // PhotoSwipe knows its slides by their place in the list.
      pswp.potentialIndex += index - pswp.currIndex;
      pswp.currIndex = index;
      if (assetId !== undefined && pswp.potentialIndex !== index) {
        // A swipe from the one that is gone stops on the one in its place.
        mainScroll.moveIndexBy(index - pswp.potentialIndex, false);
      }
      contentLoader._cachedItems = contentLoader._cachedItems.filter(
        (content) => {
          const asset = assetOf(content.data);
          const index = indexes.get(asset.id);
          if (index === undefined || !looksSame(asset, next[index])) {
            if (!content.hasSlide) {
              content.destroy();
            }
            return false;
          }
          content.index = index;
          return true;
        },
      );
      // The slides that change go first: one moving to another place would
      // otherwise be taken off the screen by the slide it leaves.
      const changed = mainScroll.itemHolders.map((holder, position) => {
        const { slide } = holder;
        const holderIndex = index - 1 + position;
        if (slide && looksSame(assetOf(slide.data), next[holderIndex])) {
          slide.index = holderIndex;
          return false;
        }
        if (slide) {
          slide.destroy();
          holder.slide = undefined;
          if (!contentLoader._cachedItems.includes(slide.content)) {
            slide.content.destroy();
          }
        }
        return true;
      });
      mainScroll.itemHolders.forEach((holder, position) => {
        if (changed[position]) {
          pswp.setContent(holder, index - 1 + position, true);
        }
      });
      const { activeElement, body } = document;
      if (assetId !== undefined && activeElement === body) {
        // Its button may have gone with it: the keys stay in the viewer.
        pswp.element?.focus({ preventScroll: true });
      }
      if (!next[pswp.potentialIndex]) {
        // What a swipe was going to is gone.
        mainScroll.moveIndexBy(0, true);
      }
      contentLoader.updateLazy();
      // Its arrows depend on how many there are.
      pswp.dispatch("change");
    },
    retry() {
      const { contentLoader, mainScroll } = pswp;
      contentLoader._cachedItems = contentLoader._cachedItems.filter(
        (content) => {
          if (content.hasSlide || !hasFailed(content)) {
            return true;
          }
          content.destroy();
          return false;
        },
      );
      for (const { slide } of mainScroll.itemHolders) {
        if (slide && hasFailed(slide.content)) {
          const { content } = slide;
          pswp.refreshSlideContent(slide.index);
          // PhotoSwipe only takes it off the screen.
          content.destroy();
        }
      }
      contentLoader.updateLazy();
    },
    destroy() {
      // One that the user closed is fading out.
      if (!pswp.isDestroying) {
        pswp.isDestroying = true;
        pswp.animations.stopAll();
        // It would take the focus back.
        pswp.events.removeAll();
        pswp.destroy();
      }
    },
  };
}

function slideData(asset: Asset | undefined): SlideData {
  if (asset?.state !== "ready") {
    return { asset, type: "placeholder" };
  }
  const { width, height } = asset;
  const longSide = Math.max(width, height, 1);
  const scale = FILL_SIZE / longSide;
  return {
    asset,
    type: asset.type === "video" ? "video" : "image",
    width: Math.round(width * scale),
    height: Math.round(height * scale),
    previewWidth: (width * Math.min(longSide, PREVIEW_SIZE)) / longSide,
  };
}

/** The zoom level at which a pixel of the preview takes one of the page. */
function previewLevel({ itemData, elementSize }: ZoomLevel): number {
  return itemData.previewWidth / (elementSize?.x || 1);
}

function assetOf(data: SlideData): Asset {
  return data.asset;
}

/** Whether a slide of one is also one of the other. */
function looksSame(asset: Asset, other: Asset | undefined): boolean {
  return (
    asset.id === other?.id && asset.state === other.state && asset.v === other.v
  );
}

async function loadPreview(
  content: Content,
  previewUrl: (asset: Asset) => Promise<string>,
) {
  const asset = assetOf(content.data);
  const image = content.element as HTMLImageElement;
  if (content.isError()) {
    // PhotoSwipe tries again but leaves the error where the image goes.
    content.slide?.container
      .querySelector(".pswp__error-msg-container")
      ?.remove();
    content.isAttached = false;
  }
  content.state = "loading";
  const isCurrent = () => content.element === image;
  try {
    const url = await previewUrl(asset);
    if (!isCurrent()) {
      return;
    }
    image.onload = () => content.onLoaded();
    image.onerror = () => content.onError();
    image.alt = assetLabel(asset);
    image.src = url;
  } catch {
    if (isCurrent()) {
      content.onError();
    }
  }
}
