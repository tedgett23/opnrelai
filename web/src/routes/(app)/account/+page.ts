import { api, type OwnAccount } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { account: await api<OwnAccount>('/account', 'GET', undefined, fetch) };
};
