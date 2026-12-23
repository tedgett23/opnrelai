import { api, message } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params }) => {
	const path = `/invites/${encodeURIComponent(params.token)}`;
	try {
		return { path, email: (await api<{ email: string }>(path, 'GET', undefined, fetch)).email, problem: '' };
	} catch (e) {
		return { path, email: '', problem: message(e) };
	}
};
