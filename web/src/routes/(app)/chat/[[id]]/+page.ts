import { api, type Chat } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params }) => ({
	chat: params.id ? await api<Chat>(`/chats/${params.id}`, 'GET', undefined, fetch) : null
});
