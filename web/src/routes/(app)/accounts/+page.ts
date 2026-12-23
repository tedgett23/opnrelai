import { api, type Account, type CustomRole } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [accounts, roles] = await Promise.all([api<Account[]>('/users', 'GET', undefined, fetch), api<CustomRole[]>('/roles', 'GET', undefined, fetch)]);
	return { accounts, roles };
};
