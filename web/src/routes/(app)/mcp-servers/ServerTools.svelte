<script lang="ts">
	// Switches single tools of a server on and off, for everyone.
	import { api, message, type McpServer, type McpTool } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	let { server, onclose, onsaved }: { server: McpServer; onclose: () => void; onsaved: () => void } = $props();
	let tools = $state<McpTool[]>([]), q = $state(''), error = $state(''), busy = $state(true);
	// svelte-ignore state_referenced_locally
	api<McpTool[]>(`/mcp/servers/${server.id}/tools`).then((t) => { tools = t; busy = false; }, (e) => (error = message(e)));
	const shown = $derived(tools.filter((t) => `${t.name} ${t.title ?? ''}`.toLowerCase().includes(q.toLowerCase())));

	async function save() {
		busy = true;
		error = '';
		try {
			await api(`/mcp/servers/${server.id}/tools`, 'PUT', { disabled: tools.filter((t) => !t.enabled).map((t) => t.name) });
			onsaved();
		} catch (e) {
			error = message(e);
			busy = false;
		}
	}
</script>

<Modal title="Tools of {server.name}" {onclose} wide>
	<p class="mb-3 text-muted">{#if !server.can_edit}Only a global admin can switch these on and off. {/if}Tools that are off are hidden from everyone. To limit a team or key, use an access policy or the key's own settings.</p>
	<div class="mb-3 flex gap-2">
		<input class="field" type="search" aria-label="Search tools" placeholder="Search" bind:value={q} />
		{#if server.can_edit}
		<button type="button" class="btn" onclick={() => shown.forEach((t) => (t.enabled = true))}>All on</button>
		<button type="button" class="btn" onclick={() => shown.forEach((t) => (t.enabled = false))}>All off</button>
		{/if}
	</div>
	<ul class="relative max-h-96 divide-y divide-line overflow-y-auto rounded-md border border-line">
		{#each shown as t (t.name)}
			<li><label class="flex cursor-pointer gap-3 p-3">
				<input type="checkbox" class="mt-1 shrink-0" disabled={!server.can_edit} bind:checked={t.enabled} />
				<span class="min-w-0">
					<span class="font-mono text-xs font-semibold break-all">{t.name}</span>
					{#if t.hints?.readOnlyHint}<span class="ml-2 text-xs text-muted">Only reads</span>{:else if t.hints?.destructiveHint}<span class="ml-2 text-xs text-warn">Can delete or overwrite</span>{/if}
					{#if t.description}<span class="mt-0.5 line-clamp-2 text-muted">{t.description}</span>{/if}
				</span>
			</label></li>
		{:else}<li class="p-6 text-center text-muted">{busy ? 'Loading…' : 'No tools match'}</li>{/each}
	</ul>
	{#if error}<p class="mt-3 text-danger" role="alert">{error}</p>{/if}
	<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={onclose}>{server.can_edit ? 'Cancel' : 'Close'}</button>{#if server.can_edit}<button class="btn btn-primary" disabled={busy} onclick={save}>Save changes</button>{/if}</div>
</Modal>
