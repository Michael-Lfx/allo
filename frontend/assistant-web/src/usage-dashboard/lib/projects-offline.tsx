import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { AutoSaveResolver } from "../../library/file-browser/store/types";

export interface ProjectOption {
  displayName?: string;
  name: string;
  path: string;
  projectPath?: string;
}

export interface ProjectCatalog {
  rootPath: string;
  defaultPath: string;
  projects: ProjectOption[];
}

export type DeviceFilesErrorCode =
  | "offline"
  | "upgrade_required"
  | "not_found"
  | "not_a_directory"
  | "permission_denied"
  | "unavailable";

export type DeviceFolderCreateErrorCode = DeviceFilesErrorCode | "already_exists" | "invalid_name";

export interface PickerDevice {
  id: string;
  name: string;
  platform: string | null;
  needsUpdate?: true;
}

export interface DeviceFilesResponse {
  path: string;
  parent: string | null;
  entries: Array<{
    name: string;
    type: "dir" | "file" | "symlink" | "other";
    hidden?: boolean;
  }>;
  truncated: boolean;
}

export interface DeviceBrowse {
  device: PickerDevice;
  folder: DeviceFilesResponse | null;
  loading: boolean;
  error: DeviceFilesErrorCode | null;
}

export class ChatApiError extends Error {
  status: number;
  constructor(message: string, status = 501) {
    super(message);
    this.name = "ChatApiError";
    this.status = status;
  }
}

export function getProjectDisplayName(name: string): string {
  return name.replace(/^projects\//, "") || name;
}

export const getProjectsAutoSavePolicy: AutoSaveResolver = () => false;

export async function listDeviceFiles(
  _deviceId: string,
  _path?: string,
  _signal?: AbortSignal,
): Promise<DeviceFilesResponse> {
  throw new ChatApiError("unavailable", 501);
}

export async function createDeviceFolder(
  _deviceId: string,
  _parent: string,
  _name: string,
): Promise<string> {
  throw new ChatApiError("unavailable", 501);
}

export function desktopFolderPicker():
  | ((initialPath?: string) => Promise<{ path: string; home: string | null } | null>)
  | null {
  return null;
}

export function useDeviceFolderBrowser(menuOpen: boolean) {
  const [browse, setBrowse] = useState<DeviceBrowse | null>(null);
  const [deviceErrorById, setDeviceErrorById] = useState<Record<string, DeviceFilesErrorCode>>({});
  const homeById = useRef(new Map<string, string>());
  const request = useRef<AbortController | null>(null);

  useEffect(() => {
    if (menuOpen) {
      setDeviceErrorById({});
      return;
    }
    request.current?.abort();
    setBrowse(null);
  }, [menuOpen]);

  const open = useCallback(async (device: PickerDevice, path?: string) => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setBrowse((current) => ({
      device,
      folder: current?.device.id === device.id ? current.folder : null,
      loading: true,
      error: null,
    }));
    try {
      const folder = await listDeviceFiles(device.id, path, controller.signal);
      if (controller.signal.aborted) return;
      if (!path) homeById.current.set(device.id, folder.path);
      setBrowse({ device, folder, loading: false, error: null });
    } catch {
      if (controller.signal.aborted) return;
      setBrowse((current) => (current ? { ...current, loading: false, error: "unavailable" } : current));
    }
  }, []);

  const close = useCallback(() => {
    request.current?.abort();
    setBrowse(null);
  }, []);

  return {
    browse,
    deviceErrorById,
    homeOf: (deviceId: string) => homeById.current.get(deviceId) ?? null,
    open,
    close,
  };
}

export function RomeProjectFolderPanel(_props: {
  path: string;
  onStartChat: (path: string) => void;
}): ReactNode {
  return null;
}
