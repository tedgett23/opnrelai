import { api, type Connection } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { servers: await api<Connection[]>('/mcp/connections', 'GET', undefined, fetch) };
};
