import { randomBytes } from 'node:crypto';
import { defineConfig, devices } from '@playwright/test';

// One crewline per run, started by e2e/global-setup.ts with the launch
// secret on stdin. The secret and port are made once in the runner and
// inherited by the workers through the environment.
process.env.CREWLINE_E2E_SECRET ??= randomBytes(32).toString('hex');
process.env.CREWLINE_E2E_PORT ??= String(41000 + Math.floor(Math.random() * 2000));

export default defineConfig({
  testDir: 'e2e',
  globalSetup: './e2e/global-setup.ts',
  fullyParallel: false,
  workers: 1,
  timeout: 60_000,
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${process.env.CREWLINE_E2E_PORT}`,
    // Stands in for the desktop window, which injects this header.
    extraHTTPHeaders: { 'x-crewline-launch': process.env.CREWLINE_E2E_SECRET },
    trace: 'off',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    { name: 'firefox', use: { ...devices['Desktop Firefox'] } },
    { name: 'webkit', use: { ...devices['Desktop Safari'] } },
  ],
});
