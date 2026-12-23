<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Person } from '#lib/api.ts';
	import AccessForm from '#lib/components/AccessForm.svelte';
	import Confirm from '#lib/components/Confirm.svelte';
	import InviteLink from '#lib/components/InviteLink.svelte';
	import LimitUse from '#lib/components/LimitUse.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { Link, Pencil, Plus, Trash2 } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	let adding = $state(false), email = $state(''), name = $state(''), role = $state('member');
	let error = $state(''), notice = $state(''), busy = $state(false);
	let link = $state<{ token: string; email: string } | null>(null);
	let editing = $state<Person | null>(null), removing = $state<Person | null>(null);

	/** One list for the built-in roles and the custom ones, which add to being a member. */
	const roles = $derived([['member', 'Member'], ...data.roles.map((r) => [r.id, r.name]), ['admin', 'Organization admin']]);
	const roleOf = (p: Person) => (p.role === 'admin' ? 'admin' : (p.role_id ?? 'member'));
	const body = (value: string) => (value === 'admin' || value === 'member' ? { role: value } : { role: 'member', role_id: value });

	async function add(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			const res = await api<{ invite: string | null }>('/members', 'POST', { email, name, ...body(role) });
			adding = false;
			if (res.invite) link = { token: res.invite, email };
			else notice = `${email} already had an account and can use this organization now.`;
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
	const invite = (p: Person) => run(async () => (link = { token: (await api<{ invite: string }>(`/members/${p.user_id}/invite`, 'POST')).invite, email: p.email }));
	async function remove(p: Person) {
		removing = null;
		await run(() => api(`/members/${p.user_id}`, 'DELETE'));
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>People</h1>
	{#if data.me.can('people')}<button class="btn btn-primary" onclick={() => { email = name = error = ''; role = 'member'; adding = true; }}><Plus size={16} />Add person</button>{/if}
</header>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

<div class="panel relative overflow-x-auto">
	<table class="w-full">
		<thead><tr><th>Person</th><th>Role</th><th>Teams</th><th>Models</th><th>Limits</th><th><span class="sr-only">Actions</span></th></tr></thead>
		<tbody>
			{#each data.people as p (p.user_id)}
				<tr>
					<td><span class="font-medium">{p.name || p.email}</span>{#if p.name}<span class="block text-xs text-muted">{p.email}</span>{/if}{#if p.disabled}<span class="block text-xs text-danger">Account disabled</span>{:else if p.pending}<span class="block text-xs text-warn">Has not signed in yet</span>{/if}</td>
					<td>
						{#if data.me.can('people')}
							<select class="field w-auto py-1" aria-label="Role of {p.email}" value={roleOf(p)} onchange={(e) => { const value = e.currentTarget.value; run(() => api(`/members/${p.user_id}`, 'PATCH', body(value))); }}>{#each roles as [value, text] (value)}<option {value}>{text}</option>{/each}</select>
						{:else}{roles.find(([v]) => v === roleOf(p))?.[1]}{/if}
						{#if p.sso}<span class="mt-1 block text-xs text-muted">From {p.sso}</span>{/if}
					</td>
					<td class="text-muted">{p.teams.join(', ') || 'None'}</td>
					<td class="text-muted">{p.models ? `${p.models.length} allowed` : 'All'}</td>
					<td><LimitUse limits={p.limits} /></td>
					<td class="text-right whitespace-nowrap">
						{#if data.me.can('people') && p.pending}<button class="icon-btn" onclick={() => invite(p)} aria-label="New invitation link for {p.email}" title="New invitation link"><Link size={16} /></button>{/if}
						{#if data.me.can('limits')}<button class="icon-btn" onclick={() => (editing = p)} aria-label="Edit limits of {p.email}" title="Edit models, tools and limits"><Pencil size={16} /></button>{/if}
						{#if data.me.can('people')}<button class="icon-btn" onclick={() => (removing = p)} aria-label="Remove {p.email}" title="Remove"><Trash2 size={16} /></button>{/if}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>
<p class="hint mt-3">Members create their own keys and see their own usage. A person's models, tools and limits apply to their personal keys.{#if data.people.some((p) => p.sso)}{' '}Roles from single sign-on follow the person's groups. Changing one here makes it yours to manage, so signing in no longer changes it or takes it away.{/if}</p>

{#if adding}
	<Modal title="Add person" onclose={() => (adding = false)}>
		<form onsubmit={add} class="space-y-4">
			<div><label class="label" for="m-email">Email</label><input id="m-email" class="field" type="email" required autocomplete="off" bind:value={email} /></div>
			<div><label class="label" for="m-name">Name</label><input id="m-name" class="field" maxlength="100" autocomplete="off" bind:value={name} /></div>
			<div><label class="label" for="m-role">Role</label><select id="m-role" class="field" bind:value={role}>{#each roles as [value, text] (value)}<option {value}>{text}</option>{/each}</select></div>
			<p class="hint">No email is sent. You get a link to pass on yourself.</p>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={() => (adding = false)}>Cancel</button><button class="btn btn-primary" disabled={busy}>Add person</button></div>
		</form>
	</Modal>
{/if}
{#if link}<InviteLink {...link} onclose={() => (link = null)} />{/if}
{#if editing}
	<AccessForm title="Access and limits for {editing.name || editing.email}" path="/members/{editing.user_id}" access={editing} above="Everything the organization may use" onclose={() => (editing = null)} onsaved={() => { editing = null; invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Remove {removing.email}?" text="They leave this organization and its teams, and their personal keys here are deleted. Their account and logs are kept.{removing.sso ? ` They come back when they sign in with ${removing.sso}, unless their groups change.` : ''}" action="Remove person" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
