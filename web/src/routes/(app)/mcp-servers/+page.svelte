<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, message, type McpServer } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
	import UsedByNote from '#lib/components/UsedByNote.svelte';
	import { CircleAlert, Pencil, Plus, RefreshCw, Trash2 } from '@lucide/svelte';
	import ServerForm from './ServerForm.svelte';
	import ServerTools from './ServerTools.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let editing = $state<McpServer | null>(null), showForm = $state(false);
	let removing = $state<McpServer | null>(null), viewing = $state<McpServer | null>(null);
	let notice = $state(''), busy = $state('');
	const connected = $derived(page.url.searchParams.get('connected'));

	function edit(s: McpServer | null) {
		editing = s;
		showForm = true;
	}
	async function saved(warning: string | null) {
		showForm = false;
		notice = warning ? `The server was saved, but its tools could not be listed. ${warning}.` : '';
		await invalidateAll();
	}
	async function run(id: string, action: () => Promise<unknown>) {
		notice = '';
		busy = id;
		try {
			await action();
		} catch (e) {
			notice = message(e);
		}
		busy = '';
		await invalidateAll();
	}
	const connect = (s: McpServer) => run(s.id, async () => location.assign((await api<{ url: string }>(`/mcp/connections/${s.id}`, 'POST')).url));
	async function remove(s: McpServer) {
		removing = null;
		await run(s.id, () => api(`/mcp/servers/${s.id}`, 'DELETE'));
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>MCP servers</h1>
	<button class="btn btn-primary" onclick={() => edit(null)}><Plus size={16} />Add server</button>
</header>

{#if notice}<p class="warning mb-4" role="status">{notice}</p>
{:else if connected}<p class="panel mb-4 p-3" role="status">The account for {connected} is connected.</p>{/if}

{#if data.servers.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>Address</th><th>Sign-in</th><th>Tools</th><th>Status</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.servers as s (s.id)}
					<tr>
						<td class="font-medium">{s.name}<UsedByNote places={data.places} value={s.used_by} owner={s.owner_id} canEdit={s.can_edit} /></td>
						<td class="text-muted"><span class="break-all">{s.url}</span>{#if s.forward_headers.length}<span class="block text-xs">Forwards {s.forward_headers.join(', ')}</span>{/if}</td>
						<td class="whitespace-nowrap">
							{#if s.auth === 'none'}<span class="text-muted">None</span>
							{:else if s.auth === 'headers'}Fixed headers<span class="block text-xs text-muted">{s.header_names.join(', ')}</span>
							{:else if s.auth === 'personal'}Personal accounts<span class="block text-xs text-muted">{s.connected} connected</span>
							{:else}Shared account
								{#if s.enabled && s.can_edit}<button class="block text-xs text-accent underline-offset-2 hover:underline" disabled={busy === s.id} onclick={() => connect(s)}>{s.connected ? 'Connect again' : 'Connect'}</button>{/if}
							{/if}
						</td>
						<td class="tabular-nums">{#if s.tool_count}<button class="text-accent underline-offset-2 hover:underline" onclick={() => (viewing = s)} aria-label="Tools of {s.name}">{s.tool_count - s.disabled_count}{#if s.disabled_count}&nbsp;of {s.tool_count}{/if}</button>{:else}<span class="text-muted">0</span>{/if}{#if s.code_mode}<span class="block text-xs whitespace-nowrap text-muted">Code mode</span>{/if}</td>
						<td>
							<label class="flex items-center gap-2"><input type="checkbox" disabled={!s.can_edit} checked={s.enabled} onchange={(e) => { const enabled = e.currentTarget.checked; run(s.id, () => api(`/mcp/servers/${s.id}`, 'PATCH', { enabled })); }} />{s.enabled ? 'On' : 'Off'}</label>
							{#if s.error && s.enabled}<span class="mt-1 flex max-w-64 gap-1.5 text-xs text-danger"><CircleAlert size={14} class="shrink-0" />{s.error}</span>
							{:else if s.version}<span class="block text-xs whitespace-nowrap text-muted">MCP {s.version}</span>{/if}
						</td>
						<td class="text-right whitespace-nowrap">
							{#if s.can_edit}
							<button class="icon-btn" disabled={busy === s.id || !s.enabled} onclick={() => run(s.id, () => api(`/mcp/servers/${s.id}/sync`, 'POST'))} aria-label="Refresh tools of {s.name}" title="Refresh tools"><RefreshCw size={16} class={busy === s.id ? 'animate-spin' : ''} /></button>
							<button class="icon-btn" onclick={() => edit(s)} aria-label="Edit {s.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removing = s)} aria-label="Delete {s.name}" title="Delete"><Trash2 size={16} /></button>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	<p class="hint mt-3">Tools are refreshed every 10 minutes. How to connect apps is under <a class="text-accent underline underline-offset-2" href="/connections">MCP tools</a>.</p>
{:else}
	<div class="panel p-10 text-center">
		<p class="font-medium">No MCP servers yet</p>
		<p class="mt-1 text-muted">Add one to offer its tools to every app that has a virtual key.</p>
	</div>
{/if}

{#if showForm}<ServerForm places={data.places} limited={!data.me.isAdmin} server={editing} onclose={() => (showForm = false)} onsaved={saved} />{/if}
{#if viewing}<ServerTools server={viewing} onclose={() => (viewing = null)} onsaved={() => { viewing = null; invalidateAll(); }} />{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text="Its tools disappear from every app, and connected accounts are forgotten." action="Delete server" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
