// Offline fail-closed transport layer for upstream API callers.
// Never performs browser network requests; every unbacked call rejects with status 501.

export class ApiError extends Error {
  status: number;
  code?: string;
  body?: unknown;

  constructor(status: number, message: string, code?: string, body?: unknown) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.body = body;
  }
}

export interface FetchJsonOptions {
  method?: string;
  json?: unknown;
  body?: unknown;
  headers?: Record<string, string>;
  signal?: AbortSignal;
  fallback?: string;
  parse?: (raw: unknown) => unknown;
}

export async function fetchJson<T = unknown>(
  _url: string,
  options?: FetchJsonOptions,
): Promise<T> {
  throw new ApiError(501, options?.fallback ?? "Unavailable in offline workspace", "UNAVAILABLE");
}

export async function fetchOk<T = void>(_url: string, options?: FetchJsonOptions): Promise<T> {
  throw new ApiError(501, options?.fallback ?? "Unavailable in offline workspace", "UNAVAILABLE");
}

export function isApiError(error: unknown): error is ApiError {
  return error instanceof ApiError;
}

export function apiErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof ApiError && error.message) return error.message;
  if (error instanceof Error && error.message) return error.message;
  return fallback;
}
