<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, day, message, type Key } from '#lib/api.ts';
	import AccessForm from '#lib/components/AccessForm.svelte';
	import AllowEdit from '#lib/components/AllowEdit.svelte';
	import Confirm from '#lib/components/Confirm.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import LimitsEdit, { fromRows, type LimitRow } from '#lib/components/LimitsEdit.svelte';
	import LimitUse from '#lib/components/LimitUse.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Select from '#lib/components/Select.svelte';
		import { Eye, Pencil, Plus, Trash2 } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let creating = $state(false), name = $state(''), expires = $state(''), owner = $state('');
	let models = $state<string[] | null>(null), tools = $state<string[] | null>(null), limits = $state<LimitRow[]>([]);
	let secret = $state(''), error = $state(''), notice = $state(''), busy = $state(false);
	let removing = $state<Key | null>(null), editing = $state<Key | null>(null);
	let again = $state(false), viewing = $state<{ name: string; secret: string } | null>(null);

	const mine = $derived(data.me.org?.member ?? false);
	const inTeams = $derived(data.teams.filter((t) => data.status.teams && t.id in data.status.teams));
	/** Who a new key can belong to: `kind:team`. */
	const owners = $derived<(readonly [string, string])[]>([
		...(data.me.can('keys') ? [['shared:', 'The organization'] as const] : []),
		...data.teams.filter((t) => data.me.can('keys') || data.me.runsTeam(t.id)).map((t) => [`shared:${t.id}`, `Team ${t.name}`] as const),
		...(mine ? [['personal:', 'Me'] as const] : []),
		...(mine ? inTeams.map((t) => [`personal:${t.id}`, `Me, in team ${t.name}`] as const) : [])
	]);
	const expired = (k: Key) => k.expires_at !== null && new Date(k.expires_at) <= new Date();
	const canLimit = (k: Key) => data.me.can('limits') || data.me.runsTeam(k.team_id);

	function open() {
		name = expires = secret = error = '';
		models = tools = null;
		limits = [];
		owner = owners[0]?.[0] ?? '';
		creating = true;
	}
	async function create(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		const [kind, team] = owner.split(':');
		try {
			// A chosen day counts until it ends, in the person's own time zone.
			const expires_at = expires ? new Date(`${expires}T23:59:59`).toISOString() : null;
			const made = await api<{ key: Key; secret: string }>('/keys', 'POST', { name, expires_at, personal: kind === 'personal', team_id: team || null, models, tools, limits: fromRows(limits) });
			secret = made.secret;
			again = made.key.viewable;
			await invalidateAll();
		} catch (err) {
			error = message(err);
		}
		busy = false;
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
	const view = (k: Key) => run(async () => {
		viewing = { name: k.name, secret: (await api<{ secret: string }>(`/keys/${k.id}/reveal`, 'POST')).secret };
	});
	async function remove(k: Key) {
		removing = null;
		await run(() => api(`/keys/${k.id}`, 'DELETE'));
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Virtual keys</h1>
	{#if owners.length}<button class="btn btn-primary" onclick={open}><Plus size={16} />Create key</button>{/if}
</header>

{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

{#if data.keys.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>Belongs to</th><th>Models and tools</th><th>Limits</th><th>Expires</th><th>Status</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.keys as k (k.id)}
					<tr>
						<td><span class="font-medium">{k.name}</span><span class="block font-mono text-xs text-muted">{k.key_hint}</span></td>
						<td>{k.owner ?? (k.team ? `Team ${k.team}` : 'Organization')}{#if k.owner && k.team}<span class="block text-xs text-muted">Team {k.team}</span>{/if}</td>
						<td class="text-muted">{k.models ? `${k.models.length} model rule${k.models.length === 1 ? '' : 's'}` : 'All models'}<span class="block text-xs">{k.tools ? `${k.tools.length} tool rule${k.tools.length === 1 ? '' : 's'}` : 'All tools'}</span></td>
						<td><LimitUse limits={k.limits} /></td>
						<td class="whitespace-nowrap {expired(k) ? 'text-danger' : 'text-muted'}">{k.expires_at ? `${expired(k) ? 'Expired ' : ''}${day(k.expires_at)}` : 'Never'}</td>
						<td><label class="flex items-center gap-2"><input type="checkbox" checked={k.enabled} onchange={(e) => { const enabled = e.currentTarget.checked; run(() => api(`/keys/${k.id}`, 'PATCH', { enabled })); }} />{k.enabled ? 'On' : 'Off'}</label></td>
						<td class="text-right whitespace-nowrap">
							{#if k.viewable}<button class="icon-btn" onclick={() => view(k)} aria-label="View {k.name}" title="View key"><Eye size={16} /></button>{/if}
							<button class="icon-btn" onclick={() => (editing = k)} aria-label="Edit {k.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removing = k)} aria-label="Delete {k.name}" title="Delete"><Trash2 size={16} /></button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else}
	<div class="panel p-10 text-center">
		<p class="font-medium">No virtual keys yet</p>
		<p class="mt-1 text-muted">Create one for each app, so you can switch it off without touching the others.</p>
	</div>
{/if}

{#if creating}
	<Modal title={!secret ? 'Create key' : again ? 'Your new key' : 'Copy your key now'} onclose={() => (creating = false)}>
		{#if secret}
			<p class="mb-3">{again ? 'You can view it again later from the list of keys.' : 'It is not shown again. If you lose it, create a new one.'}</p>
			<code class="block rounded-md bg-page p-3 text-xs break-all select-all">{secret}</code>
			<div class="mt-5 flex justify-end gap-2"><Copy text={secret} label="Copy key" /><button class="btn btn-primary" onclick={() => (creating = false)}>Done</button></div>
		{:else}
			<form onsubmit={create} class="space-y-4">
				<div><label class="label" for="k-name">Name</label><input id="k-name" class="field" required maxlength="100" placeholder="support-bot" bind:value={name} /></div>
				{#if owners.length > 1}
					<div><label class="label" for="k-owner">Belongs to</label>
						<Select id="k-owner" options={owners} value={owner} onchange={(v) => (owner = v)} />
						{#if owner.startsWith('personal')}<p class="hint">Personal keys stop working when their owner leaves.</p>{/if}
					</div>
				{/if}
				<details>
					<summary class="cursor-pointer font-medium">Expiry, models, tools and limits</summary>
					<div class="mt-4 space-y-5">
						<div><label class="label" for="k-exp">Last valid day</label><input id="k-exp" class="field" type="date" aria-describedby="k-exp-hint" bind:value={expires} /><p class="hint" id="k-exp-hint">Leave empty for a key that never expires.</p></div>
						<AllowEdit kind="models" bind:list={models} above="Everything its owner may use" />
						<AllowEdit kind="tools" bind:list={tools} above="Everything its owner may use" />
						<LimitsEdit bind:rows={limits} />
					</div>
				</details>
				{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
				<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={() => (creating = false)}>Cancel</button><button class="btn btn-primary" disabled={busy}>Create key</button></div>
			</form>
		{/if}
	</Modal>
{/if}

{#if viewing}
	<Modal title={viewing.name} onclose={() => (viewing = null)}>
		<code class="block rounded-md bg-page p-3 text-xs break-all select-all">{viewing.secret}</code>
		<div class="mt-5 flex justify-end gap-2"><Copy text={viewing.secret} label="Copy key" /><button class="btn btn-primary" onclick={() => (viewing = null)}>Done</button></div>
	</Modal>
{/if}
{#if editing}
	<AccessForm title="Edit {editing.name}" path="/keys/{editing.id}" name={editing.name} access={editing} canLimit={canLimit(editing)} above="Everything its owner may use" onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text="Apps using this key lose access right away. To pause it instead, switch it off." action="Delete key" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
