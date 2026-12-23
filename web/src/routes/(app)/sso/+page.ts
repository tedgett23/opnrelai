import { api, type CustomRole, type SsoSettings } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [sso, roles] = await Promise.all([api<SsoSettings>('/sso', 'GET', undefined, fetch), api<CustomRole[]>('/roles', 'GET', undefined, fetch)]);
	return { sso, roles };
};
