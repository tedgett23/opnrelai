import { api, type Provider, type Route } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [routes, providers] = await Promise.all([
		api<Route[]>('/routes', 'GET', undefined, fetch),
		api<Provider[]>('/providers', 'GET', undefined, fetch)
	]);
	return { routes, providers };
};
