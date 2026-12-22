import { defineConfig, devices } from "@playwright/test";

const baseURL = "http://127.0.0.1:4318";

export default defineConfig({
  testDir: "e2e",
  testMatch: "**/*.check.ts",
  use: { baseURL, locale: "es-ES" },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"], locale: "es-ES" } }],
  webServer: {
    command: "npm run build && npm run preview",
    url: baseURL,
    reuseExistingServer: false,
  },
});
