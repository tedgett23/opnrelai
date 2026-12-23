<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { api, chooseOrg } from '#lib/api.ts';
	import { Building2, ContactRound, History, KeyRound, LayoutDashboard, LogOut, Plug, ScrollText, Settings, ShieldCheck, Server, Split, UsersRound, Wrench } from '@lucide/svelte';
	import type { LayoutProps } from './$types';
	let { children, data }: LayoutProps = $props();

	const groups = $derived([
		{
			title: '',
			links: [
				{ href: '/', label: 'Overview', icon: LayoutDashboard, show: true },
				{ href: '/logs', label: 'Logs', icon: ScrollText, show: true },
				{ href: '/keys', label: 'Virtual keys', icon: KeyRound, show: true },
				{ href: '/connections', label: 'MCP tools', icon: Wrench, show: true },
				{ href: '/teams', label: 'Teams', icon: UsersRound, show: data.me.can('people') || data.me.can('limits') || data.me.runsTeam() },
				{ href: '/people', label: 'People', icon: ContactRound, show: data.me.can('people') || data.me.can('limits') },
				{ href: '/audit', label: 'Audit log', icon: History, show: data.me.can('audit') },
				{ href: '/settings', label: 'Settings', icon: Settings, show: data.me.can('settings') }
			]
		},
		{
			title: 'Install',
			links: [
				{ href: '/providers', label: 'Providers', icon: Plug, show: data.me.isAdmin },
				{ href: '/routes', label: 'Routes', icon: Split, show: data.me.isAdmin },
				{ href: '/mcp-servers', label: 'MCP servers', icon: Server, show: data.me.isAdmin },
				{ href: '/organizations', label: 'Organizations', icon: Building2, show: data.me.isAdmin },
				{ href: '/accounts', label: 'Accounts', icon: ShieldCheck, show: data.me.isAdmin }
			]
		}
	]);
	const orgs = $derived(data.status.orgs ?? []);
	async function change(id: string) {
		chooseOrg(id);
		// What is open now may not exist in the other org.
		await goto('/', { refreshAll: true });
	}
	const current = (href: string) => page.url.pathname === href || (href !== '/' && page.url.pathname.startsWith(`${href}/`));
	async function logout() {
		await api('/logout', 'POST');
		await invalidateAll();
	}
</script>

<div class="min-h-dvh md:grid md:grid-cols-[14rem_1fr]">
	<aside class="flex flex-col border-b border-line bg-panel p-3 md:sticky md:top-0 md:h-dvh md:border-r md:border-b-0">
		<div class="flex items-center gap-2.5 px-2 py-2 font-semibold">
			<img src={favicon} alt="" class="size-6" />OpnRelAI
		</div>
		{#if orgs.length > 1}
			<select class="field mt-2 py-1.5" aria-label="Organization" value={data.me.org?.id} onchange={(e) => change(e.currentTarget.value)}>
				{#each orgs as o (o.id)}<option value={o.id}>{o.name}</option>{/each}
			</select>
		{/if}
		<nav class="mt-2 flex gap-1 overflow-x-auto md:flex-col" aria-label="Main">
			{#each groups as g (g.title)}
				{#if g.title && g.links.some((l) => l.show)}<p class="mt-4 hidden px-2 pb-1 text-xs text-muted md:block">{g.title}</p>{/if}
				{#each g.links.filter((l) => l.show) as { href, label, icon: Icon } (href)}
					<a
						{href}
						aria-current={current(href) ? 'page' : undefined}
						class={['flex items-center gap-2.5 rounded-md px-2 py-1.5 whitespace-nowrap', current(href) ? 'bg-page font-medium text-accent' : 'text-muted hover:text-ink']}
					><Icon size={16} />{label}</a>
				{/each}
			{/each}
		</nav>
		<div class="mt-2 flex items-center justify-between gap-2 px-2 md:mt-auto">
			<div class="min-w-0">
				<a href="/account" class="block truncate hover:text-accent" title="Your account">{data.status.user?.email}</a>
				<p class="text-xs text-muted">Version {data.status.version}</p>
			</div>
			<button class="icon-btn" onclick={logout} aria-label="Sign out" title="Sign out"><LogOut size={16} /></button>
		</div>
	</aside>
	<main class="mx-auto w-full max-w-6xl p-4 md:p-8">{#if data.me.org || page.url.pathname === '/account'}{@render children()}{:else}
		<div class="panel p-10 text-center"><p class="font-medium">You are not in an organization yet</p><p class="mt-1 text-muted">Ask an administrator to add {data.status.user?.email} to one.</p></div>
	{/if}</main>
</div>
