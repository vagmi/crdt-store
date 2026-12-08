// Server-only: holds the crdt-store server token. The `.server` suffix makes React Router
// refuse to bundle this module into client code.
import { CrdtStore } from "@crdt-store/sdk";

function env(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
}

let store: CrdtStore | undefined;

export function crdtStore(): CrdtStore {
  store ??= new CrdtStore({
    url: env("CRDT_STORE_URL"),
    serverToken: env("CRDT_STORE_SERVER_TOKEN"),
  });
  return store;
}

/** URL browsers use to reach the crdt-store server (defaults to CRDT_STORE_URL). */
export function publicCrdtStoreUrl(): string {
  return process.env.CRDT_STORE_PUBLIC_URL ?? env("CRDT_STORE_URL");
}

/** Lifetime of tokens handed to browsers. The provider fetches a new one on reconnect. */
export const BROWSER_TOKEN_TTL_SECS = 15 * 60;
