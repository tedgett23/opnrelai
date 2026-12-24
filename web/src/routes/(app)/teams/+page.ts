import { api, type Person, type Policy, type Team } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	const { me } = await parent();
	const [teams, people, policies] = await Promise.all([api<Team[]>('/teams', 'GET', undefined, fetch), api<Person[]>('/members', 'GET', undefined, fetch), me.can('limits') ? api<Policy[]>('/policies', 'GET', undefined, fetch) : []]);
	return { teams, people, policies };
};
