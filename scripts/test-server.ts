/**
 * Vitest global setup: builds and starts the real crdt-store server for integration tests.
 *
 * Uses Postgres from DATABASE_URL (tests create docs with random ids and delete them) and an
 * in-memory object store. Exposes `crdtStoreUrl` and `serverToken` via `inject()`.
 */
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createServer } from "node:net";
import { fileURLToPath } from "node:url";
import type { TestProject } from "vitest/node";

declare module "vitest" {
  export interface ProvidedContext {
    crdtStoreUrl: string;
    serverToken: string;
  }
}

const root = fileURLToPath(new URL("..", import.meta.url));

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      srv.close(() => (typeof addr === "object" && addr ? resolve(addr.port) : reject(new Error("no port"))));
    });
  });
}

export default async function setup(project: TestProject) {
  if (!process.env.DATABASE_URL) {
    throw new Error("DATABASE_URL must be set (run tests via `direnv exec . pnpm test`)");
  }
  execFileSync("cargo", ["build", "-q", "-p", "crdt-store-server"], { cwd: root, stdio: "inherit" });

  const port = await freePort();
  const serverToken = randomBytes(24).toString("hex");
  const env: NodeJS.ProcessEnv = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (!k.startsWith("CRDT_STORE_")) env[k] = v;
  }
  const child: ChildProcess = spawn(`${root}/target/debug/crdt-store-server`, [], {
    env: {
      ...env,
      CRDT_STORE_LISTEN: `127.0.0.1:${port}`,
      CRDT_STORE_SERVER_TOKEN: serverToken,
      CRDT_STORE_BACKEND: "memory",
      RUST_LOG: process.env.RUST_LOG ?? "warn",
    },
    stdio: ["ignore", "inherit", "inherit"],
  });

  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; ; i++) {
    try {
      if ((await fetch(`${url}/readyz`)).ok) break;
    } catch {
      // not up yet
    }
    if (i > 100 || child.exitCode !== null) {
      child.kill("SIGKILL");
      throw new Error("crdt-store server did not start");
    }
    await new Promise((r) => setTimeout(r, 100));
  }

  project.provide("crdtStoreUrl", url);
  project.provide("serverToken", serverToken);

  return () => {
    child.kill("SIGTERM");
  };
}
