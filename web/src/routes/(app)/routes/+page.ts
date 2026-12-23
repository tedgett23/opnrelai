import { api, type Place, type Provider, type Route } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [routes, providers, places] = await Promise.all([
		api<Route[]>('/routes', 'GET', undefined, fetch),
		api<Provider[]>('/providers', 'GET', undefined, fetch),
		api<Place[]>('/places', 'GET', undefined, fetch)
	]);
	return { routes, providers, places };
};
