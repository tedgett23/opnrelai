<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Account, type CustomRole, type Perm } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
	import InviteLink from '#lib/components/InviteLink.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { Link, Pencil, Plus, Trash2, Unlink } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	const PERMS: [Perm, string, string][] = [
		['keys', 'Manage keys', 'Create, pause and delete everyone’s keys'],
		['people', 'Manage people', 'Add and remove people, and manage teams'],
		['limits', 'Set access and limits', 'Access policies, and budgets and rate limits of teams, people and keys'],
		['logs', 'See all usage', 'Usage and logs of the whole organization, without conversations'],
		['content', 'Read conversations', 'Saved prompts and responses, in logs they can see'],
		['settings', 'Change settings', 'Decide whether conversations and headers are saved'],
		['audit', 'Read the audit log', 'Who changed what'],
		['services', 'Add services', 'Providers, routes and MCP servers for the organization']
	];
	let notice = $state(''), error = $state('');
	let link = $state<{ token: string; email: string } | null>(null);
	let removing = $state<Account | null>(null), removingRole = $state<CustomRole | null>(null), unlinking = $state<Account | null>(null), promoting = $state<Account | null>(null);
	let role = $state<{ id: string | null; name: string; permissions: Perm[] } | null>(null);

	async function run(action: () => Promise<unknown>) {
		notice = '';
		removing = removingRole = promoting = unlinking = null;
		try {
			await action();
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
	const edit = (a: Account, change: Partial<Account>) => run(() => api(`/users/${a.id}`, 'PATCH', change));
	const invite = (a: Account) => run(async () => (link = { token: (await api<{ invite: string }>(`/users/${a.id}/invite`, 'POST')).invite, email: a.email }));
	async function saveRole(e: SubmitEvent) {
		e.preventDefault();
		if (!role) return;
		error = '';
		try {
			await api(role.id ? `/roles/${role.id}` : '/roles', role.id ? 'PUT' : 'POST', { name: role.name, permissions: role.permissions });
			role = null;
			await invalidateAll();
		} catch (err) {
			error = message(err);
		}
	}
</script>

<h1 class="mb-6">Accounts</h1>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}
<div class="panel relative overflow-x-auto">
	<table class="w-full">
		<thead><tr><th>Account</th><th>Organizations</th><th>Global admin</th><th>Status</th><th><span class="sr-only">Actions</span></th></tr></thead>
		<tbody>
			{#each data.accounts as a (a.id)}
				{#if a.id === data.status.user?.id}
					<tr><td><span class="font-medium">{a.name || a.email}</span><span class="block text-xs text-muted">{a.name ? `${a.email}, you` : 'You'}</span></td><td class="text-muted">{a.orgs.join(', ') || 'None'}</td><td>Yes</td><td>On</td><td></td></tr>
				{:else}
					<tr>
						<td><span class="font-medium">{a.name || a.email}</span>{#if a.name}<span class="block text-xs text-muted">{a.email}</span>{/if}{#if a.pending}<span class="block text-xs text-warn">Has not signed in yet</span>{:else if a.sso.length}<span class="block text-xs text-muted">Signs in with {a.sso.join(', ')}</span>{/if}</td>
						<td class="text-muted">{a.orgs.join(', ') || 'None'}</td>
						<td>{#if a.is_admin && a.admin_sso}Yes<span class="block text-xs text-muted">Through {a.admin_sso}</span>{:else}<label class="flex items-center gap-2"><input type="checkbox" checked={a.is_admin} onchange={(e) => { if (e.currentTarget.checked) { e.currentTarget.checked = false; promoting = a; } else edit(a, { is_admin: false }); }} />{a.is_admin ? 'Yes' : 'No'}</label>{/if}</td>
						<td><label class="flex items-center gap-2"><input type="checkbox" checked={!a.disabled} onchange={(e) => edit(a, { disabled: !e.currentTarget.checked })} />{a.disabled ? 'Off' : 'On'}</label></td>
						<td class="text-right whitespace-nowrap">
							<button class="icon-btn" onclick={() => invite(a)} aria-label="Password link for {a.email}" title="Link to choose a new password"><Link size={16} /></button>
							{#if a.sso.length}<button class="icon-btn" onclick={() => (unlinking = a)} aria-label="Disconnect single sign-on of {a.email}" title="Disconnect single sign-on"><Unlink size={16} /></button>{/if}
							<button class="icon-btn" onclick={() => (removing = a)} aria-label="Delete {a.email}" title="Delete"><Trash2 size={16} /></button>
						</td>
					</tr>
				{/if}
			{/each}
		</tbody>
	</table>
</div>
<p class="hint mt-3">Add people from an organization's People page. Tick <em>Global admin</em> for those who may change everything, or make a group global admins with a rule under Single sign-on. An account that is off cannot sign in, and its personal keys stop working.</p>

<header class="mt-10 mb-4 flex items-center justify-between gap-4">
	<div><h2 class="text-base font-semibold">Custom roles</h2><p class="text-muted">For people who need more than their own keys, but not everything.</p></div>
	<button class="btn" onclick={() => { error = ''; role = { id: null, name: '', permissions: [] }; }}><Plus size={16} />Add role</button>
</header>
{#if data.roles.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>May</th><th class="text-right">People</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody>
				{#each data.roles as r (r.id)}
					<tr>
						<td class="font-medium">{r.name}</td><td class="text-muted">{PERMS.filter(([p]) => r.permissions.includes(p)).map(([, t]) => t).join(', ') || 'Nothing extra'}</td><td class="text-right tabular-nums">{r.people}</td>
						<td class="text-right whitespace-nowrap">
							<button class="icon-btn" onclick={() => { error = ''; role = { id: r.id, name: r.name, permissions: [...r.permissions] }; }} aria-label="Edit {r.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removingRole = r)} aria-label="Delete {r.name}" title="Delete"><Trash2 size={16} /></button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/if}

{#if link}<InviteLink {...link} onclose={() => (link = null)} />{/if}
{#if role}
	<Modal title={role.id ? 'Edit role' : 'Add role'} onclose={() => (role = null)}>
		<form onsubmit={saveRole} class="space-y-4">
			<div><label class="label" for="r-name">Name</label><input id="r-name" class="field" required maxlength="100" placeholder="Billing" bind:value={role.name} /></div>
			<fieldset class="space-y-2.5"><legend class="label">May</legend>
				{#each PERMS as [value, title, text] (value)}
					<label class="flex items-start gap-2.5"><input class="mt-0.5" type="checkbox" {value} bind:group={role.permissions} /><span>{title}<span class="block text-xs text-muted">{text}</span></span></label>
				{/each}
			</fieldset>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={() => (role = null)}>Cancel</button><button class="btn btn-primary">Save role</button></div>
		</form>
	</Modal>
{/if}
{#if promoting}
	<Confirm title="Make {promoting.email} a global admin?" text="They can then change everything, in every organization, including provider keys and other administrators." action="Make admin" onclose={() => (promoting = null)} onconfirm={() => promoting && edit(promoting, { is_admin: true })} />
{/if}
{#if unlinking}
	<Confirm title="Disconnect {unlinking.email} from {unlinking.sso.join(', ')}?" text="They are signed out. Whoever next signs in there with this email address gets this account, so do this when their account at the provider was made again." action="Disconnect" onclose={() => (unlinking = null)} onconfirm={() => { const a = unlinking; if (a) run(() => api(`/users/${a.id}/sso`, 'DELETE')); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.email}?" text="Their account and personal keys are deleted. Logs are kept. To pause the account instead, switch it off." action="Delete account" onclose={() => (removing = null)} onconfirm={() => { const a = removing; if (a) run(() => api(`/users/${a.id}`, 'DELETE')); }} />
{/if}
{#if removingRole}
	<Confirm title="Delete {removingRole.name}?" text="Whoever has this role becomes an ordinary member." action="Delete role" onclose={() => (removingRole = null)} onconfirm={() => { const r = removingRole; if (r) run(() => api(`/roles/${r.id}`, 'DELETE')); }} />
{/if}
