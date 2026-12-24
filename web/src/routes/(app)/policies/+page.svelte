<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { allowed, api, message, type Policy } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
	import { Pencil, Plus, Trash2 } from '@lucide/svelte';
	import PolicyForm from './PolicyForm.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let editing = $state<Policy | 'new' | null>(null), removing = $state<Policy | null>(null), notice = $state('');
	async function remove(p: Policy) {
		removing = null;
		notice = '';
		try {
			await api(`/policies/${p.id}`, 'DELETE');
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Access policies</h1>
	<button class="btn btn-primary" onclick={() => (editing = 'new')}><Plus size={16} />Add policy</button>
</header>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

<div class="panel relative overflow-x-auto">
	<table class="w-full">
		<thead><tr><th>Name</th><th>Teams</th><th>Models</th><th>MCP tools</th><th><span class="sr-only">Actions</span></th></tr></thead>
		<tbody>
			{#each data.policies as p (p.id)}
				<tr>
					<td class="font-medium">{p.name}{#if p.is_default}<span class="block text-xs font-normal text-muted">For everyone without another</span>{/if}</td>
					<td class="text-muted">{p.teams.map((t) => t.name).join(', ') || 'None'}</td>
					<td class={p.models?.length === 0 ? 'text-warn' : 'text-muted'}>{allowed(p.models, 'models')}</td>
					<td class={p.tools?.length === 0 ? 'text-warn' : 'text-muted'}>{allowed(p.tools, 'tools')}</td>
					<td class="text-right whitespace-nowrap">
						<button class="icon-btn" onclick={() => (editing = p)} aria-label="Edit {p.name}" title="Edit"><Pencil size={16} /></button>
						{#if !p.is_default}<button class="icon-btn" onclick={() => (removing = p)} aria-label="Delete {p.name}" title="Delete"><Trash2 size={16} /></button>{/if}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>
<p class="hint mt-3">A policy decides which models and MCP tools a team may use. Someone in several teams chooses which one each key or chat is for. Budgets are set on teams, people and keys.</p>

{#if editing}
	<PolicyForm policy={editing === 'new' ? null : editing} teams={data.teams} onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text={removing.teams.length ? `Teams still have this policy: ${removing.teams.map((t) => t.name).join(', ')}. Give them another one first.` : 'No team has this policy, so nobody loses access.'} action="Delete policy" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
