<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Team } from '#lib/api.ts';
	import AccessForm from '#lib/components/AccessForm.svelte';
	import Confirm from '#lib/components/Confirm.svelte';
	import LimitUse from '#lib/components/LimitUse.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { Pencil, Plus, Trash2, UsersRound, X } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let creating = $state(false), name = $state(''), adding = $state('');
	let editing = $state<Team | null>(null), removing = $state<Team | null>(null), openId = $state('');
	let error = $state(''), notice = $state('');
	const members = $derived(data.teams.find((t) => t.id === openId));
	const others = $derived(data.people.filter((p) => !members?.members.some((m) => m.user_id === p.user_id)));
	const manages = (t: Team) => data.me.can('people') || data.me.runsTeam(t.id);

	async function create(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		try {
			const { id } = await api<{ id: string }>('/teams', 'POST', { name });
			creating = false;
			await invalidateAll();
			openId = id;
		} catch (err) {
			error = message(err);
		}
	}
	async function member(user: string, role: string | null) {
		error = '';
		try {
			await api(`/teams/${openId}/members/${user}`, role ? 'PUT' : 'DELETE', role ? { role } : undefined);
		} catch (err) {
			error = message(err);
		}
		adding = '';
		await invalidateAll();
	}
	async function remove(t: Team) {
		removing = null;
		notice = '';
		try {
			await api(`/teams/${t.id}`, 'DELETE');
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Teams</h1>
	{#if data.me.can('people')}<button class="btn btn-primary" onclick={() => { name = error = ''; creating = true; }}><Plus size={16} />Add team</button>{/if}
</header>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

{#if data.teams.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>People</th><th>Keys</th><th>Models</th><th>Limits</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.teams as t (t.id)}
					<tr>
						<td class="font-medium">{t.name}</td>
						<td class="tabular-nums">{t.members.length}</td>
						<td class="tabular-nums">{t.keys}</td>
						<td class="text-muted">{t.models ? `${t.models.length} allowed` : 'All'}</td>
						<td><LimitUse limits={t.limits} /></td>
						<td class="text-right whitespace-nowrap">
							{#if manages(t)}<button class="icon-btn" onclick={() => { error = ''; openId = t.id; }} aria-label="People in {t.name}" title="People"><UsersRound size={16} /></button>{/if}
							{#if data.me.can('limits')}<button class="icon-btn" onclick={() => (editing = t)} aria-label="Edit {t.name}" title="Edit"><Pencil size={16} /></button>{/if}
							{#if data.me.can('people') && data.me.can('keys')}<button class="icon-btn" onclick={() => (removing = t)} aria-label="Delete {t.name}" title="Delete"><Trash2 size={16} /></button>{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else}
	<div class="panel p-10 text-center"><p class="font-medium">No teams yet</p><p class="mx-auto mt-1 max-w-md text-muted">A team groups people and keys, so you can give them a shared budget and see what they cost together.</p></div>
{/if}

{#if creating}
	<Modal title="Add team" onclose={() => (creating = false)}>
		<form onsubmit={create} class="space-y-4">
			<div><label class="label" for="t-name">Name</label><input id="t-name" class="field" required maxlength="100" bind:value={name} /></div>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={() => (creating = false)}>Cancel</button><button class="btn btn-primary">Add team</button></div>
		</form>
	</Modal>
{/if}
{#if members}
	<Modal title="People in {members.name}" onclose={() => (openId = '')}>
		<ul class="divide-y divide-line">
			{#each members.members as m (m.user_id)}
				<li class="flex items-center gap-2 py-2">
					<span class="min-w-0 flex-1 truncate">{m.name}{#if m.sso}<span class="block text-xs text-muted">From {m.sso}</span>{/if}</span>
					<select class="field w-auto py-1" aria-label="Role of {m.name}" value={m.role} onchange={(e) => member(m.user_id, e.currentTarget.value)}><option value="member">Member</option><option value="admin">Team admin</option></select>
					<button class="icon-btn" aria-label="Remove {m.name}" title="Remove" onclick={() => member(m.user_id, null)}><X size={16} /></button>
				</li>
			{:else}<li class="py-2 text-muted">Nobody yet.</li>{/each}
		</ul>
		{#if others.length}
			<select class="field mt-3" aria-label="Add someone" bind:value={adding} onchange={() => adding && member(adding, 'member')}>
				<option value="">Add someone…</option>
				{#each others as p (p.user_id)}<option value={p.user_id}>{p.name ? `${p.name} (${p.email})` : p.email}</option>{/each}
			</select>
		{:else}<p class="mt-3 text-muted">Everyone in the organization is in this team.</p>{/if}
		<p class="hint">Team admins manage the team's people and keys, and can read its logs, including saved conversations. Removing someone deletes their personal keys in this team.{#if members.members.some((m) => m.sso)}{' '}Places from single sign-on follow the person's groups, until you change the role here.{/if}</p>
		{#if error}<p class="mt-3 text-danger" role="alert">{error}</p>{/if}
		<div class="mt-5 text-right"><button class="btn" onclick={() => (openId = '')}>Close</button></div>
	</Modal>
{/if}
{#if editing}
	<AccessForm title="Edit {editing.name}" path="/teams/{editing.id}" name={data.me.can('people') ? editing.name : undefined} access={editing} above="Everything the organization may use" onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text={removing.keys ? `Its keys are deleted too (${removing.keys}), so apps using them lose access right away. Logs are kept.` : 'Its people stay in the organization, and logs are kept.'} action="Delete team" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
