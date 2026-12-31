import { LayoutGrid, Zap } from "@flowy/design-system";
import type { ComponentType } from "react";

type BuiltinAppIconProps = { className?: string; "aria-hidden"?: boolean };
type BuiltinAppIcon = ComponentType<BuiltinAppIconProps>;

const BUILTIN_APP_ICONS: ReadonlyMap<string, BuiltinAppIcon> = new Map<string, BuiltinAppIcon>([
  ["showcases", LayoutGrid],
  ["skills", Zap],
]);

export function getBuiltinAppIcon(appId: string): BuiltinAppIcon | undefined {
  return BUILTIN_APP_ICONS.get(appId);
}
