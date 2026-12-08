import { defineConfig } from "vitest/config";

// Unit tests for app/lib (no React Router plugin, no servers needed).
export default defineConfig({
  resolve: { alias: { "~": new URL("./app", import.meta.url).pathname } },
  test: { include: ["app/**/*.test.ts"] },
});
