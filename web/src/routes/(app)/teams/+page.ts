import { api, type Person, type Team } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [teams, people] = await Promise.all([api<Team[]>('/teams', 'GET', undefined, fetch), api<Person[]>('/members', 'GET', undefined, fetch)]);
	return { teams, people };
};
