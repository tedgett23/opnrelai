<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Provider } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { Pencil, Plus, RefreshCw, Trash2 } from '@lucide/svelte';
	import ModelPrices from './ModelPrices.svelte';
	import ProviderForm from './ProviderForm.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
	const orgName = (id: string | null) => data.status.orgs?.find((o) => o.id === id)?.name;

	let editing = $state<Provider | null>(null);
	let showForm = $state(false);
	let removing = $state<Provider | null>(null);
	let viewing = $state<Provider | null>(null);
	let notice = $state('');
	let syncing = $state('');

	function edit(p: Provider | null) {
		editing = p;
		showForm = true;
	}
	async function saved(warning: string | null) {
		showForm = false;
		notice = warning ? `The provider was saved, but its models could not be listed. ${warning}. You can still use any model by name.` : '';
		await invalidateAll();
	}
	async function run(action: () => Promise<unknown>) {
		notice = '';
		try {
			await action();
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
	async function sync(p: Provider) {
		syncing = p.id;
		await run(() => api(`/providers/${p.id}/sync`, 'POST'));
		syncing = '';
	}
	async function remove(p: Provider) {
		removing = null;
		await run(() => api(`/providers/${p.id}`, 'DELETE'));
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1 class="text-xl font-semibold">Providers</h1>
	<button class="btn btn-primary" onclick={() => edit(null)}><Plus size={16} />Add provider</button>
</header>

{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

{#if data.providers.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>Base URL</th><th>Models</th><th>Status</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.providers as p (p.id)}
					<tr>
						<td class="font-medium">{p.name}{#if p.org_id}<span class="block text-xs font-normal text-muted">Only {orgName(p.org_id)}</span>{/if}{#if !p.keys.length}<span class="block text-xs font-normal text-muted">No API key</span>{/if}</td>
						<td class="text-muted">{p.base_url}{#if p.forward_headers.length}<span class="block text-xs">Forwards {p.forward_headers.join(', ')}</span>{/if}</td>
						<td class="tabular-nums"><button class="text-accent underline-offset-2 hover:underline" onclick={() => (viewing = p)} aria-label="Models and prices for {p.name}">{p.model_count}</button></td>
						<td><label class="flex items-center gap-2"><input type="checkbox" checked={p.enabled} onchange={(e) => { const enabled = e.currentTarget.checked; run(() => api(`/providers/${p.id}`, 'PATCH', { enabled })); }} />{p.enabled ? 'On' : 'Off'}</label></td>
						<td class="text-right whitespace-nowrap">
							<button class="icon-btn" disabled={syncing === p.id} onclick={() => sync(p)} aria-label="Refresh models for {p.name}" title="Refresh models"><RefreshCw size={16} class={syncing === p.id ? 'animate-spin' : ''} /></button>
							<button class="icon-btn" onclick={() => edit(p)} aria-label="Edit {p.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removing = p)} aria-label="Delete {p.name}" title="Delete"><Trash2 size={16} /></button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else}
	<div class="panel p-10 text-center">
		<p class="font-medium">No providers yet</p>
		<p class="mt-1 text-muted">Add OpenAI, Anthropic, OpenRouter, or any endpoint that speaks the OpenAI API.</p>
	</div>
{/if}

{#if showForm}<ProviderForm orgs={data.status.orgs ?? []} provider={editing} onclose={() => (showForm = false)} onsaved={saved} />{/if}

{#if viewing}<ModelPrices provider={viewing} onclose={() => (viewing = null)} />{/if}

{#if removing}
	<Modal title="Delete {removing.name}?" onclose={() => (removing = null)}>
		<p>Requests for its models will start failing, and its stored API key is erased.</p>
		<div class="mt-5 flex justify-end gap-2">
			<button class="btn" onclick={() => (removing = null)}>Cancel</button>
			<button class="btn btn-danger" onclick={() => removing && remove(removing)}>Delete provider</button>
		</div>
	</Modal>
{/if}
