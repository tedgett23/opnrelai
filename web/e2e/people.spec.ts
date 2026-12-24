// Who sees and may do what, across organizations and teams.
import { expect, test } from './app.ts';

test('the first person sets it up', async ({ fresh }) => {
	const { page } = await fresh.someone();
	await page.goto(fresh.url);
	await expect(page).toHaveURL(/\/setup$/);
	await page.getByLabel('Email').fill('admin@example.com');
	await page.getByLabel('Password').first().fill('long enough');
	await page.locator('form button').last().click();
	await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Accounts' })).toBeVisible();
});

test('an invited person chooses a password and gets in', async ({ app }) => {
	const { page } = app.admin;
	await app.admin.go('/people');
	await page.getByRole('button', { name: 'Add person' }).click();
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Email').fill('ann@example.com');
	await dialog.getByRole('button', { name: 'Add person' }).click();
	const link = await page.getByText(/\/invite\//).first().innerText();
	const ann = await app.someone();
	await ann.go(new URL(link.match(/https?:\S+/)![0]).pathname);
	await ann.page.getByLabel('Password').first().fill('long enough');
	await ann.page.locator('form button').last().click();
	await expect(ann.page.getByRole('link', { name: 'Virtual keys' })).toBeVisible();
	// An ordinary member manages nothing.
	for (const name of ['People', 'Teams', 'Access policies', 'Providers', 'Accounts']) await expect(ann.page.getByRole('link', { name, exact: true })).toHaveCount(0);
});

test('each tab keeps to its own organization', async ({ app }) => {
	const [first] = await app.admin.api('GET', '/orgs');
	const second = await app.admin.api('POST', '/orgs', { name: 'Second' });
	const one = app.admin, two = await one.tab();
	await one.go('/teams');
	await two.go('/teams');
	const choose = two.page.getByLabel('Organization', { exact: true });
	await choose.click();
	await two.page.getByRole('option', { name: 'Second' }).click();
	await expect.poll(() => two.page.evaluate(() => sessionStorage.getItem('opnrelai-org'))).toBe(second.id);
	await two.page.getByRole('link', { name: 'Teams' }).click();

	// The first tab was not touched, so what is added there belongs where it says.
	for (const [who, name] of [[one, 'Made in one'], [two, 'Made in two']] as const) {
		await who.page.getByRole('button', { name: 'Add team' }).click();
		await who.page.getByRole('dialog').getByLabel('Name').fill(name);
		await who.page.getByRole('dialog').getByRole('button', { name: 'Add team' }).click();
		await expect(who.page.getByRole('dialog', { name: `People in ${name}` })).toBeVisible();
	}
	const names = async (org: string) => (await one.api('GET', `/teams?org=${org}`)).map((t: { name: string }) => t.name);
	expect(await names(first.id)).toEqual(['Made in one']);
	expect(await names(second.id)).toEqual(['Made in two']);
	await one.page.reload();
	await expect(one.page.getByRole('cell', { name: 'Made in one', exact: true })).toBeVisible();
	// A new tab starts where the person was last.
	await two.page.reload();
	await expect(two.page.getByRole('cell', { name: 'Made in two', exact: true })).toBeVisible();
	const three = await one.tab();
	await three.go('/teams');
	await expect(three.page.getByRole('cell', { name: 'Made in two', exact: true })).toBeVisible();
});

test('running a team changes nothing in another organization', async ({ app }) => {
	const second = await app.admin.api('POST', '/orgs', { name: 'Second' });
	const ann = await app.person('ann@example.com');
	await app.admin.api('POST', `/members?org=${second.id}`, { email: 'ann@example.com', role: 'member' });
	await app.team('Here', { [ann.id]: 'admin' });
	await ann.go('/');
	const teams = ann.page.getByRole('link', { name: 'Teams' });
	await expect(teams).toBeVisible();
	await ann.page.getByLabel('Organization', { exact: true }).click();
	await ann.page.getByRole('option', { name: 'Second' }).click();
	await expect(teams).toHaveCount(0);
	expect((await ann.try('GET', `/members?org=${second.id}`)).status()).toBe(403);
});

test('leaving a team is confirmed, as it deletes keys', async ({ app }) => {
	const bob = await app.person('bob@example.com');
	// Made before he was in the team, which pays for it from then on.
	const { secret } = await bob.api('POST', '/keys', { name: 'early', personal: true });
	await app.team('Kids', { [bob.id]: 'member' });
	await bob.go('/keys');
	await expect(bob.page.getByRole('row', { name: /early/ })).toContainText('Paid for by Kids');

	const { page } = app.admin;
	await app.admin.go('/teams');
	await page.getByLabel('People in Kids').click();
	const remove = page.getByRole('button', { name: 'Remove bob@example.com' });
	await remove.click();
	const confirm = page.getByRole('dialog', { name: 'Remove bob@example.com from Kids?' });
	await expect(confirm).toContainText('This deletes 1 personal key that Kids pays for');
	await confirm.getByRole('button', { name: 'Cancel' }).click();
	expect(await app.models(secret)).toHaveLength(2);
	await remove.click();
	await confirm.getByRole('button', { name: 'Remove from team' }).click();
	await expect(page.getByText('Nobody yet.')).toBeVisible();
	expect(await app.ask(secret, 'mock/small')).toBe(401);
	expect(await bob.api('GET', '/keys')).toEqual([]);
});

test('team admins see usage, but not what was said', async ({ app }) => {
	await app.admin.api('PATCH', '/settings', { log_content: true });
	const ann = await app.person('ann@example.com'), bob = await app.person('bob@example.com');
	await app.team('Kids', { [ann.id]: 'admin', [bob.id]: 'member' });
	const { secret } = await bob.api('POST', '/keys', { name: 'bob', personal: true });
	expect(await app.ask(secret, 'mock/small')).toBe(200);
	await expect.poll(async () => (await ann.api('GET', '/logs')).logs.length).toBe(1);
	for (const [who, reads] of [[ann, false], [bob, true], [app.admin, true]] as const) {
		await who.go('/logs');
		await who.page.getByRole('row', { name: /small/ }).click();
		await expect(who.page.getByText(reads ? 'What I said' : 'You cannot read this conversation').last()).toBeVisible();
		if (!reads) await expect(who.page.getByText('What I said')).toHaveCount(0);
	}
});

test('the audit log names custom roles', async ({ app }) => {
	await app.person('bob@example.com');
	await app.admin.api('POST', '/roles', { name: 'Billing', permissions: ['limits'] });
	const { page } = app.admin;
	await app.admin.go('/people');
	await page.getByLabel('Role of bob@example.com').click();
	const saved = page.waitForResponse((r) => r.request().method() === 'PATCH');
	await page.getByRole('option', { name: 'Billing' }).click();
	await saved;
	await app.admin.go('/audit');
	await expect(page.getByRole('row', { name: /Changed access of bob/ })).toContainText('Billing');
});

test('settings are for one organization', async ({ app }) => {
	const second = await app.admin.api('POST', '/orgs', { name: 'Second' });
	const { page } = app.admin;
	await app.admin.go('/settings');
	await expect(page.getByText('These are only for Default.')).toBeVisible();
	await page.getByLabel('Save prompts and responses').click();
	await page.getByRole('button', { name: 'I understand, turn it on' }).click();
	await expect(page.getByLabel('Save prompts and responses')).toBeChecked();
	// Keeping logs for less time deletes some, so that is confirmed.
	await page.getByLabel('Days to keep logs').fill('7');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await page.getByRole('button', { name: 'Delete and save' }).click();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect.poll(async () => await app.admin.api('GET', '/settings')).toMatchObject({ log_content: true, log_retention_days: 7 });
	expect(await app.admin.api('GET', `/settings?org=${second.id}`)).toMatchObject({ log_content: false, log_retention_days: 30 });
});
