<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { allowed, api, day, message, type Key } from '#lib/api.ts';
	import AccessEdit from '#lib/components/AccessEdit.svelte';
	import AccessForm from '#lib/components/AccessForm.svelte';
	import Confirm from '#lib/components/Confirm.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import LimitsEdit, { fromRows, type LimitRow } from '#lib/components/LimitsEdit.svelte';
	import LimitUse from '#lib/components/LimitUse.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import PaidBy from '#lib/components/PaidBy.svelte';
	import Select from '#lib/components/Select.svelte';
	import { Eye, Pencil, Plus, Trash2 } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let creating = $state(false), name = $state(''), expires = $state(''), owner = $state(''), payer = $state<string | null>(null);
	let models = $state<string[] | null>(null), tools = $state<string[] | null>(null), limits = $state<LimitRow[]>([]);
	let secret = $state(''), error = $state(''), notice = $state(''), busy = $state(false);
	let removing = $state<Key | null>(null), editing = $state<Key | null>(null);
	let again = $state(false), viewing = $state<{ name: string; secret: string } | null>(null);

	const mine = $derived(data.me.org?.member ?? false);
	const inTeams = $derived(data.teams.filter((t) => data.me.org && t.id in data.me.org.teams));
	/** Who a new key can belong to: `kind:team`. */
	const owners = $derived<(readonly [string, string])[]>([
		...(data.me.can('keys') ? [['shared:', 'The organization'] as const] : []),
		...data.teams.filter((t) => data.me.can('keys') || data.me.runsTeam(t.id)).map((t) => [`shared:${t.id}`, `Team ${t.name}`] as const),
		...(mine ? [['personal:', 'Me'] as const] : [])
	]);
	const personal = $derived(owner.startsWith('personal'));
	const team = $derived(personal ? payer : owner.split(':')[1] || null);
	const expired = (k: Key) => k.expires_at !== null && new Date(k.expires_at) <= new Date();
	/** Limits that also count for a key, though they are not its own. */
	const above = (k: Key) => k.limited_by.map((l) => ({ organization: 'the organization', team: `team ${k.team}`, person: "its owner's limits" })[l]).join(', ').replace(/, ([^,]*)$/, ' and $1');
	const canLimit = (k: Key) => k.user_id === data.status.user?.id || data.me.can('limits') || data.me.runsTeam(k.team_id);

	function open() {
		name = expires = secret = error = '';
		models = tools = null;
		limits = [];
		owner = owners[0]?.[0] ?? '';
		payer = inTeams[0]?.id ?? null;
		creating = true;
	}
	async function create(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			// A chosen day counts until it ends, in the person's own time zone.
			const expires_at = expires ? new Date(`${expires}T23:59:59`).toISOString() : null;
			const made = await api<{ key: Key; secret: string }>('/keys', 'POST', { name, expires_at, personal, team_id: team, models, tools, limits: fromRows(limits) });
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
						<td>{k.owner ?? (k.team ? `Team ${k.team}` : 'Organization')}{#if k.owner && k.team}<span class="block text-xs text-muted">Paid for by {k.team}</span>{/if}</td>
						<td class="text-muted">{allowed(k.models, 'models')}<span class="block text-xs">{allowed(k.tools, 'tools')}</span></td>
						<td>
							{#if k.limits.length || !k.limited_by.length}<LimitUse limits={k.limits} />{/if}
							{#if k.limited_by.length}<span class="block max-w-56 text-xs text-muted">{k.limits.length ? 'Also limited' : 'Limited'} by {above(k)}</span>{/if}
						</td>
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

{#if !data.me.can('keys') && inTeams.some((t) => !data.me.runsTeam(t.id))}
	<p class="hint mt-3">Keys that belong to a team are only shown to its admins. You can create your own, which your team pays for.</p>
{/if}

{#if creating}
	<Modal title={!secret ? 'Create key' : again ? 'Your new key' : 'Copy your key now'} onclose={() => (creating = false)} wide={!secret}>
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
						{#if personal}<p class="hint">Personal keys stop working when their owner leaves.</p>{/if}
					</div>
				{/if}
				{#if personal}<PaidBy teams={inTeams} value={payer} onchange={(t) => (payer = t)} />{/if}
				<details>
					<summary class="cursor-pointer font-medium">Expiry, models, tools and limits</summary>
					<div class="mt-4 space-y-5">
						<div><label class="label" for="k-exp">Last valid day</label><input id="k-exp" class="field" type="date" aria-describedby="k-exp-hint" bind:value={expires} /><p class="hint" id="k-exp-hint">Leave empty for a key that never expires.</p></div>
						<AccessEdit bind:models bind:tools above="Everything its owner may use" of={{ team_id: team, user_id: personal ? data.status.user!.id : null }} />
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
	<AccessForm title="Edit {editing.name}" path="/keys/{editing.id}" name={editing.name} limits={editing.limits} key={editing} canLimit={canLimit(editing)} payers={editing.user_id === data.status.user?.id ? inTeams : []} onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text="Apps using this key lose access right away. To pause it instead, switch it off." action="Delete key" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
