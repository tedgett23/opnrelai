import { api, type McpServer } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	return { servers: await api<McpServer[]>('/mcp/servers', 'GET', undefined, fetch) };
};
