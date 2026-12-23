import { api, type AuditEntry } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent, url }) => {
	await parent();
	return { page: await api<{ entries: AuditEntry[]; more: boolean }>(`/audit?${new URLSearchParams({ q: url.searchParams.get('q') ?? '' })}`, 'GET', undefined, fetch) };
};
