import { api, type Policy, type Team } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [policies, teams] = await Promise.all([api<Policy[]>('/policies', 'GET', undefined, fetch), api<Team[]>('/teams', 'GET', undefined, fetch)]);
	return { policies, teams };
};
