import { api, type CustomRole, type Person } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [people, roles] = await Promise.all([api<Person[]>('/members', 'GET', undefined, fetch), api<CustomRole[]>('/roles', 'GET', undefined, fetch)]);
	return { people, roles };
};
