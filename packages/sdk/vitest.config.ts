import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    globalSetup: ["../../scripts/test-server.ts"],
    testTimeout: 15_000,
  },
});
