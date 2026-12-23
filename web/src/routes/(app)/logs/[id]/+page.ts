import { api, type LogDetail } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent, params }) => {
	await parent();
	return { log: await api<LogDetail>(`/logs/${params.id}`, 'GET', undefined, fetch) };
};
