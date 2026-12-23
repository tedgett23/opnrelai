import { api, type Provider } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { providers: await api<Provider[]>('/providers', 'GET', undefined, fetch) };
};
