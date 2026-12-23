import { api, type Key, type Log, type Settings } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent, url }) => {
	await parent();
	const [page, keys, settings] = await Promise.all([
		api<{ logs: Log[]; more: boolean }>(`/logs${url.search}`, 'GET', undefined, fetch),
		api<Key[]>('/keys', 'GET', undefined, fetch),
		api<Settings>('/settings', 'GET', undefined, fetch)
	]);
	return { page, keys, settings };
};
