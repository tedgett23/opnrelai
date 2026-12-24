<script lang="ts">
	import { afterNavigate, goto, invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import favicon from '#lib/assets/favicon.svg';
	import { api, chooseOrg } from '#lib/api.ts';
	import * as theme from '#lib/theme.svelte.ts';
	import Select from '#lib/components/Select.svelte';
	import { Menu, X, Building2, ContactRound, History, KeyRound, LayoutDashboard, LogIn, LogOut, MessageCircle, Monitor, Moon, Plug, ScrollText, Settings, ShieldCheck, Server, SlidersHorizontal, Split, Sun, UsersRound, Wrench } from '@lucide/svelte';
	import { tick } from 'svelte';
	import type { LayoutProps } from './$types';
	let { children, data }: LayoutProps = $props();

	/** On a phone, the menu slides over the page. */
	let open = $state(false);
	let opener: HTMLButtonElement, closer: HTMLButtonElement;
	afterNavigate(() => (open = false));
	$effect(() => {
		if (!open) return;
		closer.focus();
		// Otherwise the page behind it scrolls along.
		document.documentElement.style.overflow = 'hidden';
		return () => (document.documentElement.style.overflow = '');
	});
	function close() {
		open = false;
		// Not before the page can be used again.
		tick().then(() => opener.focus());
	}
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
				{ href: '/providers', label: 'Providers', icon: Plug, show: data.me.can('services') },
				{ href: '/routes', label: 'Routes', icon: Split, show: data.me.can('services') },
				{ href: '/mcp-servers', label: 'MCP servers', icon: Server, show: data.me.can('services') },
				{ href: '/policies', label: 'Access policies', icon: SlidersHorizontal, show: data.me.can('limits') },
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

<svelte:window
	onkeydown={(e) => { if (open && e.key === 'Escape' && !e.defaultPrevented) close(); }}
	onresize={() => { if (innerWidth >= 768) open = false; }}
/>

<!-- The chat fills the window and scrolls by itself. -->
<div class={['bg-panel md:grid md:grid-cols-[15.5rem_minmax(0,1fr)]', chat ? 'flex h-dvh flex-col' : 'min-h-dvh']}>
	<header class="sticky top-0 z-30 flex items-center gap-1.5 border-b border-line bg-page px-2 py-2 md:hidden" inert={open}>
		<button bind:this={opener} class="icon-btn p-2.5" aria-label="Open menu" aria-expanded={open} aria-controls="menu" onclick={() => (open = true)}><Menu size={20} /></button>
		<a href="/" class="flex items-center gap-2 font-semibold tracking-tight"><img src={favicon} alt="" class="size-7" />OpnRelAI</a>
	</header>
	<button class={['fixed inset-0 z-40 touch-none bg-black/50 transition-[opacity,visibility] duration-200 motion-reduce:transition-none md:hidden', !open && 'invisible opacity-0']} tabindex="-1" aria-label="Close menu" onclick={close}></button>
	<!-- Opening does not animate the visibility, as nothing hidden can get the focus. -->
	<aside id="menu" class={['flex flex-col overflow-y-auto overscroll-contain border-r border-line bg-page p-4 max-md:fixed max-md:inset-y-0 max-md:left-0 max-md:z-50 max-md:w-72 max-md:max-w-[85vw] max-md:shadow-xl max-md:duration-200 max-md:motion-reduce:transition-none md:sticky md:top-0 md:h-dvh', open ? 'max-md:transition-[translate]' : 'max-md:invisible max-md:-translate-x-full max-md:transition-[translate,visibility]']}>
		<div class="flex items-center gap-2.5 px-2 py-2 text-lg font-semibold tracking-tight">
			<img src={favicon} alt="" class="size-8" />OpnRelAI
			<button bind:this={closer} class="icon-btn ml-auto md:hidden" aria-label="Close menu" onclick={close}><X size={20} /></button>
		</div>
		<div class="flex flex-1 flex-col">
			{#if orgs.length > 1}
				<Select class="mt-2" small label="Organization" options={orgs.map((o) => [o.id, o.name] as const)} value={data.me.org?.id ?? ''} onchange={change} />
			{/if}
			<nav class="flex flex-col gap-0.5 pb-5" aria-label="Main">
				{#each groups as g (g.title)}
					{#if g.title && g.links.some((l) => l.show)}<p class="mt-5 px-3 pb-1.5 text-[11px] font-semibold tracking-widest text-muted uppercase">{g.title}</p>{/if}
					{#each g.links.filter((l) => l.show) as { href, label, icon: Icon } (href)}
						<a
							{href}
							onclick={() => (open = false)}
							aria-current={current(href) ? 'page' : undefined}
							class={['flex items-center gap-3 rounded-lg px-3 py-2 whitespace-nowrap', current(href) ? 'bg-tint font-semibold text-accent' : 'text-muted hover:bg-panel hover:text-ink']}
						><Icon size={17} />{label}</a>
					{/each}
				{/each}
			</nav>
			<div class="mt-auto flex items-center justify-between gap-2 border-t border-line px-1 pt-4">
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
	<main class={['min-w-0', chat && 'min-h-0 flex-1']} inert={open}>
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
