<script lang="ts">
	import { afterNavigate, goto, invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { api, chooseOrg } from '#lib/api.ts';
	import * as theme from '#lib/theme.svelte.ts';
	import { Menu, X, Building2, ContactRound, History, KeyRound, LayoutDashboard, LogIn, LogOut, MessageCircle, Monitor, Moon, Plug, ScrollText, Settings, ShieldCheck, Server, Split, Sun, UsersRound, Wrench } from '@lucide/svelte';
	import type { LayoutProps } from './$types';
	let { children, data }: LayoutProps = $props();

	let open = $state(false);
	afterNavigate(() => (open = false));
	const ThemeIcon = $derived({ system: Monitor, light: Sun, dark: Moon }[theme.current()]);

	const groups = $derived([
		{
			title: 'Workspace',
			links: [
				{ href: '/', label: 'Overview', icon: LayoutDashboard, show: true },
				{ href: '/chat', label: 'Chat', icon: MessageCircle, show: true },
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
			title: 'Administration',
			links: [
				{ href: '/providers', label: 'Providers', icon: Plug, show: data.me.isAdmin },
				{ href: '/routes', label: 'Routes', icon: Split, show: data.me.isAdmin },
				{ href: '/mcp-servers', label: 'MCP servers', icon: Server, show: data.me.isAdmin },
				{ href: '/organizations', label: 'Organizations', icon: Building2, show: data.me.isAdmin },
				{ href: '/sso', label: 'Single sign-on', icon: LogIn, show: data.me.isAdmin },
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
	const chat = $derived(current('/chat'));
	async function logout() {
		await api('/logout', 'POST');
		await invalidateAll();
	}
</script>

<!-- The chat fills the window and scrolls by itself. -->
<div class={['bg-panel md:grid md:grid-cols-[15.5rem_minmax(0,1fr)]', chat ? 'flex h-dvh flex-col' : 'min-h-dvh']}>
	<aside class="flex flex-col border-b border-line bg-page p-3 md:overflow-y-auto md:p-4 md:sticky md:top-0 md:h-dvh md:border-r md:border-b-0">
		<div class="flex items-center gap-2.5 px-2 py-2 text-lg font-semibold tracking-tight">
			<img src={favicon} alt="" class="size-8" />OpnRelAI
			<button class="icon-btn ml-auto md:hidden" aria-label="Toggle navigation" aria-expanded={open} onclick={() => (open = !open)}>
				{#if open}<X size={20} />{:else}<Menu size={20} />{/if}
			</button>
		</div>
		<div class={['flex-1 flex-col md:flex', open ? 'flex' : 'hidden']}>
			{#if orgs.length > 1}
				<select class="field mt-2 py-1.5" aria-label="Organization" value={data.me.org?.id} onchange={(e) => change(e.currentTarget.value)}>
					{#each orgs as o (o.id)}<option value={o.id}>{o.name}</option>{/each}
				</select>
			{/if}
			<nav class="flex flex-col gap-0.5 pb-5" aria-label="Main">
				{#each groups as g (g.title)}
					{#if g.title && g.links.some((l) => l.show)}<p class="mt-5 px-3 pb-1.5 text-[11px] font-semibold tracking-widest text-muted uppercase">{g.title}</p>{/if}
					{#each g.links.filter((l) => l.show) as { href, label, icon: Icon } (href)}
						<a
							{href}
							aria-current={current(href) ? 'page' : undefined}
							class={['flex items-center gap-3 rounded-lg px-3 py-2 whitespace-nowrap', current(href) ? 'bg-tint font-semibold text-accent' : 'text-muted hover:bg-panel hover:text-ink']}
						><Icon size={17} />{label}</a>
					{/each}
				{/each}
			</nav>
			<div class="mt-2 flex items-center justify-between gap-2 border-t border-line px-1 pt-4 md:mt-auto">
				<span class="grid size-8 shrink-0 place-items-center rounded-full bg-tint font-semibold text-accent uppercase" aria-hidden="true">{(data.status.user?.name || data.status.user?.email)?.[0]}</span>
				<div class="min-w-0 flex-1">
					<a href="/account" class="block truncate text-xs font-medium hover:text-accent" title="Your account">{data.status.user?.email}</a>
					<p class="text-xs text-muted">Version {data.status.version}</p>
				</div>
				<button class="icon-btn" onclick={theme.next} aria-label="Theme: {theme.current()}. Change it" title="Theme: {theme.current()}"><ThemeIcon size={16} /></button>
				<button class="icon-btn" onclick={logout} aria-label="Sign out" title="Sign out"><LogOut size={16} /></button>
			</div>
		</div>
	</aside>
	<main class={['min-w-0', chat && 'min-h-0 flex-1']}>
		<div class={[chat && data.me.org ? 'h-full' : 'mx-auto px-4 py-7 md:p-8 xl:p-12', chat ? '' : page.url.pathname === '/logs' ? 'max-w-[100rem]' : 'max-w-6xl']}>
			{#if data.me.org || page.url.pathname === '/account'}
				{@render children()}
			{:else}
				<div class="panel p-10 text-center">
					<p class="font-medium">You are not in an organization yet</p>
					<p class="mt-1 text-muted">Ask an administrator to add {data.status.user?.email} to one.</p>
				</div>
			{/if}
		</div>
	</main>
</div>
