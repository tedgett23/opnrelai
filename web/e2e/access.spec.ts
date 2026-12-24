// Access policies, keys and limits.
import { expect, test } from './app.ts';

test('a policy limits a team to what is picked', async ({ app }) => {
	const kids = await app.team('Kids');
	const { secret } = await app.admin.api('POST', '/keys', { name: 'kids', team_id: kids });
	expect(await app.models(secret)).toEqual(['mock/large', 'mock/small']);
	const { page } = app.admin;
	await app.admin.go('/policies');
	await page.getByRole('button', { name: 'Add policy' }).click();
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Name', { exact: true }).fill('Careful');
	await dialog.getByLabel('Kids').check();
	await dialog.getByLabel('Only these').first().check();
	await expect(dialog.getByText('Nothing is allowed yet, so every request is refused.')).toBeVisible();
	await dialog.getByLabel('Add a provider or route').click();
	await page.getByRole('option', { name: 'mock' }).click();
	const models = dialog.getByRole('button', { name: /^Models of mock/ });
	await expect(models).toContainText('All models');
	await models.click();
	// A pattern can be typed as well.
	await page.keyboard.type('sm*');
	await page.getByRole('option', { name: 'sm*' }).click();
	// This closes the list, and not the dialog around it.
	await page.keyboard.press('Escape');
	await expect(models).toContainText('sm*');
	await dialog.getByRole('button', { name: 'Add policy' }).click();
	await expect(page.getByRole('row', { name: /Careful/ })).toContainText('Kids');
	expect(await app.models(secret)).toEqual(['mock/small']);
	expect(await app.ask(secret, 'mock/large')).toBe(403);
});

test('someone in several teams chooses which one pays', async ({ app }) => {
	const bob = await app.person('bob@example.com');
	const [kids, parents] = [await app.team('Kids', { [bob.id]: 'member' }), await app.team('Parents', { [bob.id]: 'member' })];
	await app.admin.api('POST', '/policies', { name: 'Careful', models: ['mock/small'], tools: null, teams: [kids] });
	expect(parents).toBeTruthy();
	await bob.go('/keys');
	await expect(bob.page.getByText('Keys that belong to a team are only shown to its admins.')).toBeVisible();
	await bob.page.getByRole('button', { name: 'Create key' }).click();
	const dialog = bob.page.getByRole('dialog');
	await dialog.getByLabel('Name', { exact: true }).fill('mine');
	await dialog.getByLabel('Paid for by').click();
	await bob.page.getByRole('option', { name: 'Kids' }).click();
	await expect(dialog.getByText('its usage is tracked under Kids')).toBeVisible();
	await dialog.getByRole('button', { name: 'Create key' }).click();
	const secret = await dialog.locator('code').innerText();
	await dialog.getByRole('button', { name: 'Done' }).click();
	expect(await app.models(secret)).toEqual(['mock/small']);

	await bob.page.getByLabel('Edit mine').click();
	await dialog.getByLabel('Paid for by').click();
	await bob.page.getByRole('option', { name: 'Parents' }).click();
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(bob.page.getByRole('row', { name: /mine/ })).toContainText('Paid for by Parents');
	expect(await app.models(secret)).toEqual(['mock/large', 'mock/small']);
});

test('the list of keys tells whose limits count, and they hold', async ({ app }) => {
	const kids = await app.team('Kids');
	const { secret } = await app.admin.api('POST', '/keys', { name: 'script', team_id: kids });
	await app.admin.api('POST', '/keys', { name: 'free' });
	const { page } = app.admin;
	await app.admin.go('/teams');
	await page.getByLabel('Edit Kids').click();
	const dialog = page.getByRole('dialog');
	await dialog.getByText('Add limit').click();
	await dialog.getByLabel('Amount').fill('1');
	await dialog.getByLabel('Unit').click();
	await page.getByRole('option', { name: 'Requests', exact: false }).first().click();
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(page.getByRole('row', { name: /Kids/ })).toContainText('0 requests of 1');

	await app.admin.go('/keys');
	await expect(page.getByRole('row', { name: /script/ })).toContainText('Limited by team Kids');
	await expect(page.getByRole('row', { name: /free/ })).not.toContainText('Limited');
	expect(await app.ask(secret, 'mock/small')).toBe(200);
	expect(await app.ask(secret, 'mock/small')).toBe(429);
	// Nodes write down what was used every so often.
	await expect(async () => {
		await app.admin.go('/teams');
		await expect(page.getByRole('row', { name: /Kids/ })).toContainText('1 requests of 1', { timeout: 500 });
	}).toPass();
});
