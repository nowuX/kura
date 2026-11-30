import { defineConfig, devices } from "@playwright/test";

// End-to-end tests against `api` and `codec` built here (`pnpm e2e` builds them).
export default defineConfig({
  testDir: "e2e",
  // Apart from Vitest's own names.
  testMatch: "*.e2e.ts",
  fullyParallel: true,
  forbidOnly: process.env.CI !== undefined,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: { trace: "retain-on-failure", locale: "en-US" },
  projects: [{ name: "chromium", use: devices["Desktop Chrome"] }],
});
