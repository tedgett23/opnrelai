<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, share, type Route, type Target } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import UsedByNote from '#lib/components/UsedByNote.svelte';
	import { Pencil, Plus, Trash2 } from '@lucide/svelte';
	import RouteForm from './RouteForm.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let editing = $state<Route | null>(null), showForm = $state(false);
	let removing = $state<Route | null>(null), notice = $state('');

	const names = $derived(new Map(data.providers.map((p) => [p.id, p.name])));
	const steps = (r: Route) => [...new Set(r.targets.map((t) => t.tier))].map((tier) => r.targets.filter((t) => t.tier === tier));
	function describe(targets: Target[]) {
		const total = targets.reduce((n, t) => n + t.weight, 0);
		return targets.map((t) => `${names.get(t.provider_id)}/${t.model}${targets.length > 1 ? ` (${share(t.weight, total)})` : ''}`).join(', ');
	}
	function edit(r: Route | null) {
		editing = r;
		showForm = true;
	}
	async function saved() {
		showForm = false;
		await invalidateAll();
	}
	async function remove(r: Route) {
		removing = null;
		notice = '';
		try {
			await api(`/routes/${r.id}`, 'DELETE');
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Routes</h1>
	{#if data.providers.length}<button class="btn btn-primary" onclick={() => edit(null)}><Plus size={16} />Add route</button>{/if}
</header>

{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

{#if data.routes.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Model name</th><th>Goes to</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.routes as r (r.id)}
					<tr>
						<td class="align-top font-medium break-all">{r.name}<UsedByNote places={data.places} value={r.used_by} owner={r.owner_id} canEdit={r.can_edit} /></td>
						<td class="break-all">{#each steps(r) as s, i (i)}<p class={i ? 'text-muted' : ''}>{i ? 'Then ' : ''}{describe(s)}</p>{:else}{#if r.can_edit}<p class="text-danger">No targets left. Its providers were deleted.</p>{/if}{/each}</td>
						<td class="text-right whitespace-nowrap">
							{#if r.can_edit}
							<button class="icon-btn" onclick={() => edit(r)} aria-label="Edit {r.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removing = r)} aria-label="Delete {r.name}" title="Delete"><Trash2 size={16} /></button>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else}
	<div class="panel p-10 text-center">
		<p class="font-medium">No routes yet</p>
		<p class="mx-auto mt-1 max-w-md text-muted">A route is a model name of your own. It can split traffic between models and fall back to others when one fails. Models also work without one, as <code>provider/model</code>.</p>
		{#if !data.providers.length}<a href="/providers" class="btn mt-4">Add a provider first</a>{/if}
	</div>
{/if}

{#if showForm}<RouteForm places={data.places} limited={!data.me.isAdmin} route={editing} providers={data.providers} onclose={() => (showForm = false)} onsaved={saved} />{/if}
{#if removing}
	<Modal title="Delete {removing.name}?" onclose={() => (removing = null)}>
		<p>Apps that ask for this model name will start failing.</p>
		<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={() => (removing = null)}>Cancel</button><button class="btn btn-danger" onclick={() => removing && remove(removing)}>Delete route</button></div>
	</Modal>
{/if}
