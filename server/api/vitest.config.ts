import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    globalSetup: ["./test/postgres.ts"],
    testTimeout: 15_000,
    hookTimeout: 20_000,
  },
});
