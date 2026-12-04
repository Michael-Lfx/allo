/** Type surface for the JS host. Keep in sync with `host.mjs`. */

export interface McpServerConfig {
  name?: string;
  command: string[];
  env?: Record<string, string>;
  credential_fields?: Array<{ key: string; kind?: "secret" | "plain"; required?: boolean }>;
  oauth?: {
    authorization_url: string;
    token_url: string;
    client_id: string;
    scopes?: string[];
    redirect_port?: number;
  } | null;
}

export interface CreateHostOptions {
  dataDir?: string;
  host?: string;
  port?: number;
  mcpServers?: Record<string, McpServerConfig>;
}

export interface HostInstance {
  url: string;
  port: number;
  protocolVersion: string;
  close(): Promise<void>;
}

export const PROTOCOL_VERSION: string;
export const SERVER_NAME: string;
export const SERVER_VERSION: string;

export function createHost(options?: CreateHostOptions): Promise<HostInstance>;
