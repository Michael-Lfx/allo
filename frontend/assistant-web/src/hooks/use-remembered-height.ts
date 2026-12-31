import { type CSSProperties, type RefCallback, useCallback, useState } from "react";

/** How many heights a block remembers; the oldest goes first. */
const MAX_ITEMS = 20;

type Heights = [item: string, layout: string, height: number][];
const memoryHeights = new Map<string, Heights>();

function layoutAt(): string {
  return typeof window === "undefined" ? "default" : `${window.innerWidth}`;
}

function readHeights(key: string): Heights {
  return memoryHeights.get(key) ?? [];
}

/**
 * Holds a block's place at the height it last had for `item`, for content whose
 * length nothing else tells. `measure` goes on the loaded block and `placeholder` on
 * the one that stands in for it.
 */
export function useRememberedHeight(
  block: string,
  item: string,
): { measure: RefCallback<HTMLElement>; placeholder: CSSProperties | undefined } {
  const key = `flowy.loading-height.${block}`;
  const [height] = useState(
    () => readHeights(key).find(([stored, layout]) => stored === item && layout === layoutAt())?.[2],
  );
  const measure = useCallback(
    (element: HTMLElement | null) => {
      if (!element || typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(() => {
        const now = Math.round(element.getBoundingClientRect().height);
        if (now === 0) return;
        const layout = layoutAt();
        const others = readHeights(key).filter((entry) => entry[0] !== item || entry[1] !== layout);
        const next: Heights = [[item, layout, now] as [string, string, number], ...others].slice(0, MAX_ITEMS);
        memoryHeights.set(key, next);
      });
      observer.observe(element);
      return () => observer.disconnect();
    },
    [key, item],
  );
  return {
    measure,
    placeholder: height === undefined ? undefined : { height, overflow: "hidden" },
  };
}
