<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, money, type Org } from '#lib/api.ts';
	import AccessForm from '#lib/components/AccessForm.svelte';
	import Confirm from '#lib/components/Confirm.svelte';
	import LimitUse from '#lib/components/LimitUse.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { Pencil, Plus, Trash2 } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
	let creating = $state(false), name = $state(''), error = $state(''), notice = $state('');
	let editing = $state<Org | null>(null), removing = $state<Org | null>(null);

	async function create(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			await api('/orgs', 'POST', { name });
			creating = false;
			await invalidateAll();
		} catch (err) {
			error = message(err);
		}
	}
	async function remove(o: Org) {
		removing = null;
		notice = '';
		try {
			await api(`/orgs/${o.id}`, 'DELETE');
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Organizations</h1>
	<button class="btn btn-primary" onclick={() => { name = error = ''; creating = true; }}><Plus size={16} />Add organization</button>
</header>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}
<div class="panel relative overflow-x-auto">
	<table class="w-full">
		<thead><tr><th>Name</th><th class="text-right">People</th><th class="text-right">Teams</th><th class="text-right">Cost this month</th><th>Models</th><th>Limits</th><th><span class="sr-only">Actions</span></th></tr></thead>
		<tbody class="tabular-nums">
			{#each data.orgs as o (o.id)}
				<tr>
					<td class="font-medium">{o.name}</td><td class="text-right">{o.people}</td><td class="text-right">{o.teams}</td><td class="text-right">{money(o.cost_nanos)}</td>
					<td class="text-muted">{o.models ? `${o.models.length} allowed` : 'All'}</td>
					<td><LimitUse limits={o.limits} /></td>
					<td class="text-right whitespace-nowrap">
						<button class="icon-btn" onclick={() => (editing = o)} aria-label="Edit {o.name}" title="Edit"><Pencil size={16} /></button>
						{#if data.orgs.length > 1}<button class="icon-btn" onclick={() => (removing = o)} aria-label="Delete {o.name}" title="Delete"><Trash2 size={16} /></button>{/if}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>
<p class="hint mt-3">Organizations keep people, keys, logs and costs apart. Most installs only need one.</p>

{#if creating}
	<Modal title="Add organization" onclose={() => (creating = false)}>
		<form onsubmit={create} class="space-y-4">
			<div><label class="label" for="o-name">Name</label><input id="o-name" class="field" required maxlength="100" bind:value={name} /></div>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={() => (creating = false)}>Cancel</button><button class="btn btn-primary">Add organization</button></div>
		</form>
	</Modal>
{/if}
{#if editing}
	<AccessForm title="Edit {editing.name}" path="/orgs/{editing.id}" name={editing.name} access={editing} above="Everything shared with this organization" onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text="Its teams and keys are deleted, and apps using its keys lose access right away. People keep their accounts. Providers, routes and MCP servers that only it could use are kept, but nobody can use them until you choose who may." action="Delete organization" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
