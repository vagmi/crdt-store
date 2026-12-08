import { defineConfig } from "@playwright/test";

// Expects the crdt-store server and this app to be running already
// (see apps/web/README.md). Override the app URL with E2E_BASE_URL.
export default defineConfig({
  testDir: "e2e",
  timeout: 30_000,
  use: {
    baseURL: process.env.E2E_BASE_URL ?? "http://localhost:5173",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
});
