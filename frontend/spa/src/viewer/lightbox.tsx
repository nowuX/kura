import "photoswipe/style.css";
import PhotoSwipe, { type ItemHolder, type SlideData } from "photoswipe";
import { createRoot, type Root } from "react-dom/client";
import type { Asset } from "@/api/types.gen";
import { momentLabel } from "@/grid/dates";
import { Placeholder } from "@/grid/thumbnail";
import { mediaUrl } from "@/lib/media";
import { m } from "@/paraglide/messages";

/** The long side of a preview (design/derived-images.md). */
const PREVIEW_SIZE = 2048;

/** How much every photo can be enlarged, at least. */
const MIN_ZOOM = 2;

const HIDE_MS = 200;

type Content = NonNullable<ItemHolder["slide"]>["content"];

const SCROLL_KEYS = new Set([" ", "PageUp", "PageDown", "Home", "End"]);

export interface Lightbox {
  /** The assets to go through, which include the one on screen or are ignored. */
  update(assets: readonly Asset[]): void;
  /** Tries again the previews that failed. */
  retry(): void;
  /** Leaves nothing on screen at once; `onClose` is not called. */
  destroy(): void;
}

/** Shows one of `assets` full screen, over everything else. */
export function openLightbox({
  assets: initial,
  assetId,
  previewUrl,
  onShow,
  onClose,
}: {
  assets: readonly Asset[];
  assetId: string;
  previewUrl: (asset: Asset) => Promise<string>;
  /** Told each asset that comes on screen after the first. */
  onShow: (asset: Asset) => void;
  /** The user closed it. */
  onClose: () => void;
}): Lightbox {
  let assets = initial;
  let shownId = assetId;
  const placeholders = new Map<Content, Root>();
  const focused = document.activeElement;

  const removePlaceholder = (content: Content) => {
    const root = placeholders.get(content);
    placeholders.delete(content);
    // React may be drawing now.
    queueMicrotask(() => root?.unmount());
  };

  const pswp = new PhotoSwipe({
    index: assets.findIndex(({ id }) => id === assetId),
    loop: false,
    bgOpacity: 1,
    showHideAnimationType: "fade",
    showAnimationDuration: 0,
    hideAnimationDuration: HIDE_MS,
    // At 1, a pixel of the preview takes one of the page.
    secondaryZoomLevel: ({ fit }) =>
      Math.max(Math.min(1, fit * 3), fit * MIN_ZOOM),
    maxZoomLevel: ({ fit }) => Math.max(1, fit * MIN_ZOOM),
    counter: false,
    // It would scroll the page to what it focuses.
    returnFocus: false,
    closeTitle: m.close(),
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
    const { state } = assetOf(content.data);
    if (state !== "ready") {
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
  pswp.on("contentDestroy", ({ content }) => removePlaceholder(content));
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
  pswp.on("keydown", ({ originalEvent }) => {
    const { key, target } = originalEvent;
    const isPress = key === " " && target instanceof HTMLButtonElement;
    // The page behind stays where it is.
    if (SCROLL_KEYS.has(key) && !isPress) {
      originalEvent.preventDefault();
    }
  });
  pswp.on("close", onClose);
  pswp.on("destroy", () => {
    for (const content of placeholders.keys()) {
      removePlaceholder(content);
    }
    const { activeElement, body } = document;
    const hadFocus =
      activeElement === body || pswp.element?.contains(activeElement);
    if (hadFocus && focused instanceof HTMLElement) {
      focused.focus({ preventScroll: true });
    }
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
    update(next) {
      const { contentLoader, mainScroll } = pswp;
      const indexes = new Map(next.map(({ id }, index) => [id, index]));
      const index = indexes.get(shownId);
      if (index === undefined || pswp.isDestroying) {
        return;
      }
      assets = next;
      // PhotoSwipe knows its slides by their place in the list.
      pswp.potentialIndex += index - pswp.currIndex;
      pswp.currIndex = index;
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
      mainScroll.itemHolders.forEach((holder, position) => {
        const { slide } = holder;
        const holderIndex = index - 1 + position;
        if (slide && looksSame(assetOf(slide.data), next[holderIndex])) {
          slide.index = holderIndex;
        } else {
          pswp.setContent(holder, holderIndex, true);
          if (slide && !contentLoader._cachedItems.includes(slide.content)) {
            slide.content.destroy();
          }
        }
      });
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
        (content) => content.hasSlide || !content.isError(),
      );
      for (const { slide } of mainScroll.itemHolders) {
        if (slide?.content.isError()) {
          pswp.refreshSlideContent(slide.index);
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
  const scale = Math.min(1, PREVIEW_SIZE / Math.max(width, height));
  return {
    asset,
    type: "image",
    width: Math.round(width * scale),
    height: Math.round(height * scale),
  };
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
    image.alt = m.photo_label({ date: momentLabel(asset.captured_at) });
    image.src = url;
  } catch {
    if (isCurrent()) {
      content.onError();
    }
  }
}
