import { redirect } from '@sveltejs/kit';
import { api, chooseOrg, chosenOrg, type Perm, type Status } from '#lib/api.ts';
// Sets the colors before anything is drawn, on the sign-in page too.
import '#lib/theme.svelte.ts';
import type { LayoutLoad } from './$types';

export const ssr = false;

export const load: LayoutLoad = async ({ fetch, url }) => {
	const status = await api<Status>('/status', 'GET', undefined, fetch);
	const path = url.pathname;
	const orgs = status.orgs ?? [];
	const org = orgs.find((o) => o.id === chosenOrg()) ?? orgs.find((o) => o.member) ?? orgs[0] ?? null;
	// Also forgets an org that is gone or was chosen by someone else on this computer.
	chooseOrg(org?.id ?? null);
	const me = {
		org,
		isAdmin: status.user?.is_admin ?? false,
		runsTeam: (id?: string | null) => (id ? status.teams?.[id] === true : Object.values(status.teams ?? {}).includes(true)),
		can: (p: Perm) => org?.permissions.includes(p) ?? false
	};
	if (!path.startsWith('/invite/')) {
		const wanted = !status.setup_done ? '/setup' : !status.user ? '/login' : null;
		if (wanted && path !== wanted) redirect(307, wanted);
		if (!wanted && (path === '/setup' || path === '/login')) redirect(307, '/');
	}
	return { status, me };
};
