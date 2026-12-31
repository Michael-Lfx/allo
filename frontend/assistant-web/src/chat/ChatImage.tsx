import {
  cloneElement,
  createContext,
  isValidElement,
  useContext,
  useMemo,
  useRef,
  useState,
  type ComponentPropsWithoutRef,
  type ReactElement,
  type ReactNode,
} from "react";
import { X } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { ControlledZoom } from "@flowy/design-system";
import { useDesktop } from "../hooks/use-desktop";
import { replyPictures, VIEWER_PICTURE_ATTR } from "./reply-pictures";
import { cn } from "@flowy/design-system";
import {
  isLocalMedia,
  ImagePreviewContent,
  type PreviewContentProps,
  viewerMargin,
} from "./composer/ImagePreviewContent";

const NoGlyph = () => null;

/** The file name at the end of `src`, without its query. */
function fileNameOf(src: string): string {
  return decodeURIComponent(src.split(/[?#]/)[0]?.split("/").at(-1) ?? "") || src;
}

/**
 * True inside a Markdown link. A tap on a linked picture belongs to the link,
 * so the picture does not open the viewer there.
 */
export const InsideLinkContext = createContext(false);

// A picture on this instance's asset routes loads as a thumbnail this wide.
// The viewer shows the original, or a large picture at 2048 until asked for
// the original (`viewer-sources`); Download saves the original.
const THUMBNAIL_WIDTH = 900;
// The narrowest width at which the instance sends the original of a picture it
// cannot shrink (thumbnail-response.ts); below it, it answers 404.
const ORIGINAL_FALLBACK_WIDTH = 900;
// How long a tap waits to learn the original's size before the viewer opens.
const OPEN_WAIT_MS = 400;

/**
 * Opens its picture in the viewer on a tap: over the chat, or in a window of
 * its own in a desktop app that has one. `src` is the original, which
 * Download saves; `thumbnail` is what `children` shows. The viewer swaps in
 * the original, or for a picture past `VIEWER_ORIGINAL_MAX_BYTES` its 2048
 * px version with a button for the original. A hover or press starts asking
 * the original's size, and a tap opens the viewer once it is known, or after
 * `OPEN_WAIT_MS` with the 2048 version. The viewer's component is stable for
 * one picture, so a streaming re-render does not remount an open viewer. It
 * downloads the original even while the viewer still shows the thumbnail.
 * `children` is the picture's `<img>`, which it marks, so the viewer can page
 * to the other pictures of the same message.
 */
export function ZoomableImage({
  src,
  alt,
  thumbnail,
  children,
}: {
  src: string;
  alt?: string;
  thumbnail: string;
  children: ReactNode;
}) {
  const { t } = useTranslation("chat");
  const desktop = useDesktop();
  const trigger = useRef<HTMLImageElement>(null);
  const [zoomed, setZoomed] = useState(false);
  const zoomSrc = src;
  // One component for the picture's whole life, so a re-render, or a message
  // that moves its pictures while it streams, never remounts an open viewer.
  const latestSrc = useRef(src);
  latestSrc.current = src;
  const ZoomContent = useMemo(
    () =>
      function ReplyImagePreviewContent(props: PreviewContentProps) {
        return (
          <ImagePreviewContent
            {...props}
            inReply
            downloadSrc={latestSrc.current}
            pictures={() => replyPictures(trigger.current)}
          />
        );
      },
    [],
  );
  if (!isLocalMedia(src) || !isLocalMedia(thumbnail)) return null;
  const marked = isValidElement(children)
    ? cloneElement(children as ReactElement<Record<string, unknown>>, {
        ref: trigger,
        [VIEWER_PICTURE_ATTR]: "",
        "data-viewer-src": src,
        "data-viewer-alt": alt ?? "",
      })
    : children;
  return (
    <ControlledZoom
      isZoomed={zoomed}
      onZoomChange={setZoomed}
      a11yNameButtonZoom={t("composer.previewImage")}
      a11yNameButtonUnzoom={t("composer.closeImagePreview")}
      classDialog="pending-image-preview"
      IconZoom={NoGlyph}
      IconUnzoom={X}
      ZoomContent={ZoomContent}
      zoomImg={zoomSrc === thumbnail ? undefined : { src: zoomSrc, alt }}
      canSwipeToUnzoom={false}
      zoomMargin={viewerMargin(desktop)}
    >
      {marked}
    </ControlledZoom>
  );
}

type ChatImageProps = ComponentPropsWithoutRef<"img"> & {
  node?: unknown;
  /** Replaces the wrapper's vertical margin, for a picture that sits in a row. */
  wrapperClassName?: string;
  /** The thumbnail width to ask the server for: one of `IMAGE_THUMBNAIL_WIDTHS`. */
  thumbnailWidth?: number;
  /** Sits on the picture's corner, as a reaction does, and takes no room. */
  badge?: ReactNode;
};

/**
 * A video or audio file in a chat message, with the browser's own controls.
 * Only its metadata loads until it plays. One that cannot be played, because
 * of a codec the browser lacks or a failed load, becomes a chip for the file,
 * so it can still be saved.
 */
export function ChatMedia({
  src: linked,
  kind,
  label,
}: {
  src: string;
  kind: "video" | "audio";
  label?: string;
}) {
  const [failed, setFailed] = useState(false);
  const src = linked;
  const name = label || "—";
  if (!isLocalMedia(src)) return <span>{name}</span>;
  return (
    <div data-streamdown="media-wrapper" className="my-4 inline-block max-w-full">
      {failed ? (
        <span>{name}</span>
      ) : kind === "video" ? (
        <video
          controls
          preload="metadata"
          src={src}
          aria-label={label}
          className="h-auto max-h-72 w-auto max-w-full rounded-8"
          onError={() => setFailed(true)}
        >
          {label}
        </video>
      ) : (
        <audio
          controls
          preload="metadata"
          src={src}
          aria-label={label}
          className="w-72 max-w-full"
          onError={() => setFailed(true)}
        >
          {label}
        </audio>
      )}
    </div>
  );
}

/**
 * A picture in a chat message, on a line of its own: text in the same Markdown
 * paragraph sits above or below it, never beside it. A tap opens the viewer,
 * which can also download it. Inside a link, the tap follows the link instead. The wrapper and image
 * keep Streamdown's `data-streamdown` hooks, so the kit's block spacing applies.
 * A picture that fails to load shows a line of text, not a broken icon.
 */
export function ChatImage({
  node: _node,
  src: linked,
  alt,
  className,
  wrapperClassName,
  thumbnailWidth = THUMBNAIL_WIDTH,
  badge,
  onError,
  srcSet: _srcSet,
  ...props
}: ChatImageProps) {
  const { t } = useTranslation("chat");
  const [failedSrc, setFailedSrc] = useState<string>();
  const insideLink = useContext(InsideLinkContext);
  if (!linked) return null;
  if (!isLocalMedia(linked)) return <span>{alt || t("markdown.imageNotAvailable")}</span>;
  const src = linked;
  const thumbnail = src;
  const image = (
    <img
      loading="lazy"
      decoding="async"
      {...props}
      src={thumbnail}
      alt={alt}
      data-streamdown="image"
      className={cn("h-auto max-h-72 w-auto max-w-full rounded-8 object-contain", className)}
      onError={(event) => {
        setFailedSrc(src);
        onError?.(event);
      }}
    />
  );

  return (
    <div
      data-streamdown="image-wrapper"
      className={cn(
        "my-4 block w-fit max-w-full",
        badge !== undefined && "relative",
        wrapperClassName,
      )}
    >
      {failedSrc === src ? (
        <span
          data-streamdown="image-fallback"
          title={alt}
          className="text-ui italic text-muted-foreground"
        >
          {t("markdown.imageNotAvailable")}
        </span>
      ) : insideLink ? (
        image
      ) : (
        <ZoomableImage src={src} alt={alt} thumbnail={thumbnail}>
          {image}
        </ZoomableImage>
      )}
      {badge}
    </div>
  );
}
