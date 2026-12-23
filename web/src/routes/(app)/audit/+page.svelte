<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { amount, api, message, time, type AuditEntry, type Limit } from '#lib/api.ts';
	import { Search } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	const ACTIONS: Record<string, string> = {
		'install.setup': 'Set up the install as', 'org.create': 'Added organization', 'org.update': 'Changed organization', 'org.delete': 'Deleted organization',
		'team.create': 'Added team', 'team.update': 'Changed team', 'team.delete': 'Deleted team', 'team.member': 'Set a member of team', 'team.remove': 'Removed a member of team',
		'person.add': 'Added', 'person.update': 'Changed access of', 'person.remove': 'Removed', 'person.link': 'Made a password link for',
		'user.update': 'Changed account', 'user.delete': 'Deleted account', 'user.password': 'Set the password of',
		'role.create': 'Added role', 'role.update': 'Changed role', 'role.delete': 'Deleted role',
		'key.create': 'Created key', 'key.update': 'Changed key', 'key.delete': 'Deleted key', 'key.view': 'Viewed key',
		'provider.create': 'Added provider', 'provider.update': 'Changed provider', 'provider.delete': 'Deleted provider', 'price.update': 'Changed the price of',
		'sso.create': 'Added sign-in connection', 'sso.update': 'Changed sign-in connection', 'sso.delete': 'Deleted sign-in connection',
		'sso.connect': 'Connected their account to', 'sso.disconnect': 'Disconnected an account from',
		'route.create': 'Added route', 'route.update': 'Changed route', 'route.delete': 'Deleted route', 'settings.update': 'Changed settings of',
		'mcp_server.create': 'Added MCP server', 'mcp_server.update': 'Changed MCP server', 'mcp_server.delete': 'Deleted MCP server', 'mcp_server.tools': 'Chose the tools of',
		'mcp.connect': 'Connected an account to', 'mcp.disconnect': 'Disconnected an account from'
	};
	let extra = $derived.by(() => {
		let pages = $state({ from: data.page, entries: [] as AuditEntry[], more: data.page.more });
		return pages;
	});
	const entries = $derived([...data.page.entries, ...extra.entries]);
	const q = $derived(page.url.searchParams.get('q') ?? '');
	let error = $state('');

	let typing: ReturnType<typeof setTimeout>;
	function search(value: string) {
		clearTimeout(typing);
		typing = setTimeout(() => goto(`/audit?${new URLSearchParams({ q: value })}`, { reset: false, replace: true }), 250);
	}
	async function more() {
		const into = extra;
		error = '';
		try {
			const res = await api<{ entries: AuditEntry[]; more: boolean }>(`/audit?${new URLSearchParams({ q, before: entries[entries.length - 1].id })}`);
			into.entries = [...into.entries, ...res.entries];
			into.more = res.more;
		} catch (e) {
			error = message(e);
		}
	}
	function describe(key: string, v: unknown): string {
		if (key === 'limits') return (v as Limit[]).map((l) => `${amount(l.metric, l.amount)} per ${l.period}${l.strict ? ', strict' : ''}`).join('; ') || 'none';
		if (key === 'models' || key === 'tools') return v === null ? 'all' : (v as string[]).join(', ') || 'none';
		if (typeof v === 'boolean') return v ? 'yes' : 'no';
		if (Array.isArray(v) && v.every((x) => typeof x === 'string')) return v.join(', ') || 'none';
		return typeof v === 'object' ? JSON.stringify(v) : String(v);
	}
</script>

<h1 class="mb-6">Audit log</h1>
<label class="relative mb-4 block max-w-md">
	<span class="sr-only">Search the audit log</span>
	<Search size={14} class="absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
	<input class="field pl-8" type="search" placeholder="Person, key, provider…" value={q} oninput={(e) => search(e.currentTarget.value)} />
</label>
{#if entries.length}
	<div class="panel overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Time</th><th>Who</th><th>What</th><th>Details</th></tr></thead>
			<tbody>
				{#each entries as e (e.id)}
					<tr>
						<td class="whitespace-nowrap text-muted">{time(e.ts)}</td><td class="break-all">{e.actor}</td>
						<td>{ACTIONS[e.action] ?? e.action} <strong class="font-medium break-all">{e.target}</strong></td>
						<td class="text-xs break-words text-muted">{#each Object.entries(e.details) as [k, v] (k)}<span class="block">{k.replaceAll('_', ' ')}: {describe(k, v)}</span>{/each}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	{#if error}<p class="mt-4 text-danger" role="alert">{error}</p>{/if}
	{#if extra.more}<div class="mt-4 text-center"><button class="btn" onclick={more}>Load more</button></div>{/if}
{:else}
	<div class="panel p-10 text-center"><p class="font-medium">{q ? 'Nothing matches your search' : 'Nothing has been changed yet'}</p></div>
{/if}
