import { api, type Place, type Provider } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [providers, places] = await Promise.all([
		api<Provider[]>('/providers', 'GET', undefined, fetch),
		api<Place[]>('/places', 'GET', undefined, fetch)
	]);
	return { providers, places };
};
