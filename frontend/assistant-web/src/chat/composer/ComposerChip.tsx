import { cn } from "@flowy/design-system";

// PA keeps the attachment card and its check/cancel actions.
// Geometry shared by the chip's remove button and the upload ring: one 20px
// box in the same trailing position.
const TRAILING_SLOT = "relative -mr-1 ml-1 shrink-0 rounded-full p-1";

export function UploadRing({
  progress,
  label,
  className,
}: {
  progress: number | null;
  label?: string;
  className?: string;
}) {
  // r=5 in a 12px box matches the X icon's size-3 footprint.
  const RADIUS = 5;
  const CIRCUMFERENCE = 2 * Math.PI * RADIUS;
  const indeterminate = progress === null;
  const fraction = indeterminate ? 0.25 : Math.max(0, Math.min(1, progress));
  return (
    <span
      className={cn(TRAILING_SLOT, "opacity-80", className)}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={indeterminate ? undefined : Math.round(fraction * 100)}
    >
      <svg
        viewBox="0 0 12 12"
        className={cn("size-3 -rotate-90", indeterminate && "animate-spin")}
        aria-hidden
      >
        <circle
          cx="6"
          cy="6"
          r={RADIUS}
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          className="opacity-25"
        />
        <circle
          cx="6"
          cy="6"
          r={RADIUS}
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeDasharray={CIRCUMFERENCE}
          strokeDashoffset={CIRCUMFERENCE * (1 - fraction)}
          className={indeterminate ? undefined : "transition-[stroke-dashoffset]"}
        />
      </svg>
    </span>
  );
}
