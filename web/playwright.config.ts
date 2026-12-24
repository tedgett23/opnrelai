import { defineConfig } from '@playwright/test';

// Tests the program as it was last built, with the UI in web/build. See e2e/app.ts.
export default defineConfig({
	testDir: 'e2e',
	fullyParallel: true,
	workers: 3,
	timeout: 30_000,
	expect: { timeout: 7_000 },
	reporter: 'list',
	use: { actionTimeout: 7_000, screenshot: 'only-on-failure', trace: 'retain-on-failure' }
});
