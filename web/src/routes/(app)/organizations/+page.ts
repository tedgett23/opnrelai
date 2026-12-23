import { api, type Org } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { orgs: await api<Org[]>('/orgs', 'GET', undefined, fetch) };
};
