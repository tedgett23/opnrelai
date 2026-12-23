import { api, type McpServer, type Place } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent }) => {
	await parent();
	const [servers, places] = await Promise.all([
		api<McpServer[]>('/mcp/servers', 'GET', undefined, fetch),
		api<Place[]>('/places', 'GET', undefined, fetch)
	]);
	return { servers, places };
};
