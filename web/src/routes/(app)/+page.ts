import { api, type Key, type Provider, type Stats } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent, url }) => {
	// Lets the root layout redirect to login first.
	const { me } = await parent();
	const range = url.searchParams.get('range') ?? '24h';
	const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
	if (!me.org) return { providers: [], keys: [], models: [], stats: null, range };
	const [providers, keys, models, stats] = await Promise.all([
		me.can('services') ? api<Provider[]>('/providers', 'GET', undefined, fetch) : null,
		api<Key[]>('/keys', 'GET', undefined, fetch),
		api<{ routes: string[]; models: string[] }>('/models', 'GET', undefined, fetch),
		api<Stats>(`/stats?${new URLSearchParams({ range, tz })}`, 'GET', undefined, fetch)
	]);
	return { providers, keys, models: [...models.routes, ...models.models], stats, range };
};
