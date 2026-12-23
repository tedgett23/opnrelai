import { api, type Key, type Team } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	const { me } = await parent();
	if (!me.org) return { keys: [], teams: [] };
	const [keys, teams] = await Promise.all([api<Key[]>('/keys', 'GET', undefined, fetch), api<Team[]>('/teams', 'GET', undefined, fetch)]);
	return { keys, teams };
};
