<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, message, type Connection } from '#lib/api.ts';
	import Copy from '#lib/components/Copy.svelte';
	import { CircleCheck } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	const address = `${location.origin}/mcp`;
	const config = JSON.stringify({ mcpServers: { opnrelai: { type: 'http', url: address, headers: { Authorization: 'Bearer YOUR_VIRTUAL_KEY' } } } }, null, 2);
	let notice = $state(''), busy = $state('');
	const connected = $derived(page.url.searchParams.get('connected')), failed = $derived(page.url.searchParams.get('failed'));
	const tools = (n: number) => (n === 1 ? '1 tool' : `${n} tools`);

	async function run(s: Connection, action: () => Promise<unknown>) {
		notice = '';
		busy = s.id;
		try {
			await action();
		} catch (e) {
			notice = message(e);
		}
		busy = '';
		await invalidateAll();
	}
	const connect = (s: Connection) => run(s, async () => location.assign((await api<{ url: string }>(`/mcp/connections/${s.id}`, 'POST')).url));
</script>

<header class="mb-6"><h1 class="text-xl font-semibold">MCP tools</h1></header>

{#if notice || failed}<p class="warning mb-4 break-words" role="status">{notice || failed}</p>
{:else if connected}<p class="panel mb-4 p-3" role="status">Your {connected} account is connected.</p>{/if}

{#if data.servers.length}
	<div class="panel mb-6 divide-y divide-line">
		{#each data.servers as s (s.id)}
			<div class="p-4">
				<div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
					<div class="min-w-0">
						<p class="font-medium">{s.name}</p>
						<p class="text-xs text-muted">{#if s.personal && s.connected}<CircleCheck size={12} class="mr-1 inline" />Your account is connected{:else if s.personal && s.broken}Your account has to be connected again{:else if s.personal}Uses your own account{:else if !s.connected}Waiting for an administrator to connect it{:else if !s.tools.length}Not available right now{:else}Ready to use{/if}{#if s.code_mode}{' · '}Code mode{/if}</p>
					</div>
					{#if s.personal}
						{#if s.connected}<button class="btn" disabled={busy === s.id} onclick={() => run(s, () => api(`/mcp/connections/${s.id}`, 'DELETE'))} aria-label="Disconnect {s.name}">Disconnect</button>
						{:else}<button class="btn btn-primary" disabled={busy === s.id} onclick={() => connect(s)} aria-label="Connect {s.name}">Connect</button>{/if}
					{/if}
				</div>
				{#if s.tools.length}
					<details class="mt-2">
						<summary class="cursor-pointer text-muted">{tools(s.tools.length)}</summary>
						<dl class="mt-2 max-h-96 space-y-2 overflow-y-auto">
							{#each s.tools as t (t.name)}<div><dt class="font-mono text-xs font-semibold break-all">{t.name}</dt><dd class="line-clamp-2 text-muted">{t.description}</dd></div>{/each}
						</dl>
					</details>
				{/if}
			</div>
		{/each}
	</div>
{:else}
	<div class="panel mb-6 p-10 text-center">
		<p class="font-medium">No MCP servers yet</p>
		<p class="mt-1 text-muted">{#if data.me.isAdmin}<a class="text-accent underline underline-offset-2" href="/mcp-servers">Add one</a> to offer its tools here.{:else}An administrator can add them.{/if}</p>
	</div>
{/if}

<section class="panel p-4">
	<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
		<div class="min-w-0"><h2 class="font-semibold">Connect an app</h2><p class="text-muted">One address has the tools of every server your key may use: <code class="break-all">{address}</code></p></div>
		<Copy text={config} label="Copy configuration" />
	</div>
	<pre class="overflow-x-auto rounded-md bg-page p-4 font-mono text-xs leading-relaxed">{config}</pre>
	{#if data.servers.some((s) => s.code_mode)}<p class="hint">Servers in code mode do not list their tools. The app gets four tools instead, to look them up and call them from a script.</p>{/if}
	<p class="hint">Add a server's name, such as <code>{address}/{data.servers.find((s) => s.tools.length)?.name ?? 'github'}</code>, to use only that one. Its prompts and resources are then available too.{#if data.servers.some((s) => s.personal)}{' '}Servers that use your own account only appear with a personal key.{/if}</p>
</section>
