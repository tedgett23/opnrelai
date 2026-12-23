<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import { page } from '$app/state';
	import { api, message, type Sso } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
	import { takeNotice } from '#lib/notice.ts';
	import { Pencil, Plus, Trash2 } from '@lucide/svelte';
	import type { PageProps } from './$types';
	import ConnectionForm from './ConnectionForm.svelte';
	let { data }: PageProps = $props();

	// Set when coming back from a test sign-in.
	// svelte-ignore state_referenced_locally
	const tested = data.sso.connections.find((c) => c.id === page.url.searchParams.get('tested'));
	let form = $state<{ connection: Sso | null; tested: boolean } | null>(tested ? { connection: tested, tested: true } : null);
	let removing = $state<Sso | null>(null), notice = $state(takeNotice());

	async function close() {
		form = null;
		if (page.url.search) await goto('/sso', { reset: false, replace: true });
	}
	async function remove(c: Sso) {
		removing = null;
		notice = '';
		try {
			await api(`/sso/${c.id}`, 'DELETE');
		} catch (e) {
			notice = message(e);
		}
		await invalidateAll();
	}
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Single sign-on</h1>
	<button class="btn btn-primary" onclick={() => (form = { connection: null, tested: false })}><Plus size={16} />Add connection</button>
</header>
{#if notice}<p class="warning mb-4" role="status">{notice}</p>{/if}

{#if data.sso.connections.length}
	<div class="panel relative overflow-x-auto">
		<table class="w-full">
			<thead><tr><th>Name</th><th>Issuer</th><th class="text-right">Rules</th><th class="text-right">People</th><th>Status</th><th><span class="sr-only">Actions</span></th></tr></thead>
			<tbody class="tabular-nums">
				{#each data.sso.connections as c (c.id)}
					<tr>
						<td class="font-medium">{c.name}</td><td class="break-all text-muted">{c.issuer}</td>
						<td class={['text-right', !c.rules.length && 'text-warn']}>{c.rules.length || 'None'}</td><td class="text-right">{c.people}</td><td>{c.enabled ? 'On' : 'Off'}</td>
						<td class="text-right whitespace-nowrap">
							<button class="icon-btn" onclick={() => (form = { connection: c, tested: false })} aria-label="Edit {c.name}" title="Edit"><Pencil size={16} /></button>
							<button class="icon-btn" onclick={() => (removing = c)} aria-label="Delete {c.name}" title="Delete"><Trash2 size={16} /></button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	<p class="hint mt-3">Groups are looked at each time someone signs in. If someone is removed at the provider, switch off their account here too: their keys keep working until then.</p>
{:else}
	<div class="panel p-10 text-center"><p class="font-medium">Everyone signs in with a password</p><p class="mx-auto mt-1 max-w-md text-muted">Connect an OpenID Connect provider, such as Authentik, Keycloak, Entra ID, Okta or Google, and put people in teams by their groups there. Passwords keep working.</p></div>
{/if}

{#if form}
	<ConnectionForm {...form} orgs={data.sso.orgs} roles={data.roles} onclose={close} onsaved={async () => { await close(); await invalidateAll(); }} />
{/if}
{#if removing}
	<Confirm title="Delete {removing.name}?" text="Nobody can sign in with it any more. People keep their accounts and their places in organizations and teams, but those without a password need a link from you to sign in." action="Delete connection" onclose={() => (removing = null)} onconfirm={() => removing && remove(removing)} />
{/if}
