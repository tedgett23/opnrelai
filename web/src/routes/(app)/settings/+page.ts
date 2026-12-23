import { api, type Settings } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { settings: await api<Settings>('/settings', 'GET', undefined, fetch) };
};
