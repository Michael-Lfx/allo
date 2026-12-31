export interface DraftDeviceFolder {
  deviceId: string;
  deviceName: string;
  path: string;
  home: string | null;
}

function separatorOf(path: string): "/" | "\\" {
  return /^[A-Za-z]:\\/.test(path) || (path.includes("\\") && !path.includes("/")) ? "\\" : "/";
}

export function tildePath(path: string, home: string | null): string {
  if (!home || home === separatorOf(home)) return path;
  if (path === home) return "~";
  const sep = separatorOf(home);
  const prefix = home.endsWith(sep) ? home : home + sep;
  return path.startsWith(prefix) ? `~${sep}${path.slice(prefix.length)}` : path;
}

export function deviceFolderLabel(folder: DraftDeviceFolder): string {
  const where = folder.home ? tildePath(folder.path, folder.home) : deviceFolderName(folder.path);
  return `${folder.deviceName}:${where}`;
}

export function childPath(path: string, name: string): string {
  const sep = separatorOf(path);
  return path.endsWith(sep) ? path + name : path + sep + name;
}

export function deviceFolderName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts.at(-1) ?? path;
}

export function pathSegments(path: string): { key: string; text: string }[] {
  let prefix = "";
  return path.split(/(?<=[\\/])/).map((text) => {
    prefix += text;
    return { key: prefix, text };
  });
}
