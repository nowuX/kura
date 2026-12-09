import { defineConfig, devices } from "@playwright/test";

// `pnpm e2e` runs the end-to-end tests against `api` and `codec` built here, and
// `pnpm e2e:compose` the exit tests of each phase against the Compose stack.
export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  // Every core in CI, where the runner has 4 and the default takes half.
  workers: process.env.CI ? "100%" : undefined,
  forbidOnly: process.env.CI !== undefined,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: { trace: "retain-on-failure", locale: "en-US" },
  // Apart from Vitest's own names.
  projects: [
    {
      name: "chromium",
      testMatch: "*.e2e.ts",
      use: devices["Desktop Chrome"],
    },
    {
      name: "compose",
      testMatch: "*.exit.ts",
      // One stack at a time.
      workers: 1,
      use: devices["Desktop Chrome"],
    },
  ],
});
