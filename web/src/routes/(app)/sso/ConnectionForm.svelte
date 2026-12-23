<script lang="ts">
	import { api, message, signInWith, type CustomRole, type Sso, type Place, type SsoResult } from '#lib/api.ts';
	import Copy from '#lib/components/Copy.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Select from '#lib/components/Select.svelte';
	import { ArrowDown, ArrowUp, CircleCheck, Plus, TriangleAlert, X } from '@lucide/svelte';
	let { connection, tested, orgs, roles, onclose, onsaved }: {
		connection: Sso | null;
		/** Opens with the claims of the test sign-in that just finished. */
		tested: boolean;
		orgs: Place[];
		roles: CustomRole[];
		onclose: () => void;
		onsaved: () => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	const start = connection;
	let id = $state(start?.id ?? '');
	let name = $state(start?.name ?? ''), issuer = $state(start?.issuer ?? '');
	let clientId = $state(start?.client_id ?? ''), secret = $state(''), hasSecret = $state(start?.has_secret ?? false);
	let scopes = $state(start?.scopes ?? 'openid profile email'), claim = $state(start?.groups_claim ?? 'groups');
	let domains = $state(start?.domains.join(', ') ?? '');
	let trust = $state(start?.trust_email ?? false), enabled = $state(start?.enabled ?? true);

	/** Stands for the whole install, instead of an organization. */
	const INSTALL = 'install';
	/** Stands for a team named after the group. */
	const NAMED = 'named';
	/** `role` holds the id of a custom role, or the name of a built-in one. */
	type Row = { n: number; group: string; org: string; team: string; role: string };
	let next = 0;
	// svelte-ignore state_referenced_locally
	const blank = (): Row => ({ n: next++, group: '', org: orgs[0]?.id ?? '', team: '', role: 'member' });
	let rows = $state<Row[]>(start ? start.rules.map((r) => ({ n: next++, group: r.group_name, org: r.org_id ?? INSTALL, team: r.team_from_group ? NAMED : (r.team_id ?? ''), role: r.role_id ?? r.role })) : [blank()]);
	const teams = (org: string) => orgs.find((o) => o.id === org)?.teams ?? [];
	function move(i: number, by: number) {
		const [row] = rows.splice(i, 1);
		rows.splice(i + by, 0, row);
	}

	const redirect = `${location.origin}/api/sso/callback`;
	const terms = $derived({
		issuer, groups_claim: claim, domains: domains.split(/[\s,]+/).filter(Boolean), trust_email: trust,
		rules: rows.map((r) => r.org === INSTALL ? { group_name: r.group, org_id: null, team_id: null, team_from_group: false, role: 'admin', role_id: null } : ({
			group_name: r.group, org_id: r.org, team_id: r.team === NAMED ? null : r.team || null, team_from_group: r.team === NAMED,
			...(r.role === 'admin' || r.role === 'member' ? { role: r.role, role_id: null } : { role: 'member', role_id: r.role })
		}))
	});
	let error = $state(''), busy = $state(false);

	async function save() {
		const body = { ...terms, name, client_id: clientId, client_secret: secret || null, scopes, enabled };
		if (id) await api(`/sso/${id}`, 'PUT', body);
		else id = (await api<{ id: string }>('/sso', 'POST', body)).id;
		hasSecret ||= !!secret;
		secret = '';
	}
	async function attempt(action: () => Promise<unknown>) {
		busy = true;
		error = '';
		try {
			await action();
		} catch (e) {
			error = message(e);
		}
		busy = false;
	}
	let element = $state<HTMLFormElement>();
	const signIn = () => element?.reportValidity() && attempt(async () => { await save(); await signInWith(id, 'test'); });

	let sample = $state(''), result = $state<SsoResult | null>(null), problem = $state('');
	// svelte-ignore state_referenced_locally
	let trying = $state(tested);
	// svelte-ignore state_referenced_locally
	if (tested || start?.has_sample) api(`/sso/${id}/sample`).then((claims) => (sample = JSON.stringify(claims, null, 2)), () => {});
	// Follows the rules as they are edited.
	$effect(() => {
		const body = { ...terms, id: id || null, sample };
		result = null;
		problem = '';
		if (!trying || !sample.trim()) return;
		let stale = false;
		const timer = setTimeout(() => {
			api<SsoResult>('/sso/try', 'POST', body).then((r) => { if (!stale) result = r; }, (e) => { if (!stale) problem = message(e); });
		}, 200);
		return () => {
			stale = true;
			clearTimeout(timer);
		};
	});
	const roleName = (role: string, roleId: string | null) => (roleId ? (roles.find((r) => r.id === roleId)?.name ?? 'custom role') : role === 'admin' ? 'organization admin' : 'member');
	const teamRole = (role: string) => (role === 'admin' ? 'team admin' : 'team member');
	const orgName = (id: string) => orgs.find((o) => o.id === id)?.name;
</script>

<Modal title={start ? `Edit ${start.name}` : 'Add connection'} {onclose} wide>
	<form bind:this={element} onsubmit={(e) => { e.preventDefault(); attempt(async () => { await save(); onsaved(); }); }} class="space-y-5">
		<div class="rounded-lg bg-page p-3">
			<p class="text-muted">Create an OpenID Connect application at your provider with this redirect address:</p>
			<div class="mt-1 flex items-center gap-2"><code class="min-w-0 break-all">{redirect}</code><Copy text={redirect} label="Copy redirect address" small /></div>
		</div>
		<div class="grid gap-4 sm:grid-cols-2">
			<div><label class="label" for="c-name">Name</label><input id="c-name" class="field" required maxlength="50" placeholder="Authentik" aria-describedby="c-name-hint" bind:value={name} /><p class="hint" id="c-name-hint">The button says “Sign in with {name || '…'}”.</p></div>
			<div><label class="label" for="c-issuer">Issuer address</label><input id="c-issuer" class="field" type="url" required placeholder="https://login.example.com" aria-describedby="c-issuer-hint" bind:value={issuer} /><p class="hint" id="c-issuer-hint">Its <code>openid-configuration</code> address works too.</p></div>
			<div><label class="label" for="c-id">Client ID</label><input id="c-id" class="field" required autocomplete="off" bind:value={clientId} /></div>
			<div><label class="label" for="c-secret">Client secret</label><input id="c-secret" class="field" type="password" autocomplete="new-password" placeholder={hasSecret ? 'Stored. Type to replace it' : ''} bind:value={secret} /></div>
		</div>

		<fieldset>
			<legend class="label">Who gets access</legend>
			<p class="mb-3 text-muted">People get a place for each group that matches. Use <code>*</code> as a wildcard, or alone for everyone the provider lets in. If two rules give different roles in the same place, the one nearer the top counts.</p>
			<div class="space-y-2">
				{#each rows as r, i (r.n)}
					<div class="flex flex-wrap items-center gap-2 rounded-lg border border-line p-2">
						<input class="field min-w-32 flex-1" aria-label="Group" required placeholder="Group" autocomplete="off" bind:value={r.group} />
						<Select class="max-w-44" label="Organization" options={[...orgs.map((o) => [o.id, o.name] as const), [INSTALL, 'All organizations']]} value={r.org} onchange={(v) => { r.org = v; r.team = ''; r.role = 'member'; }} />
						{#if r.org === INSTALL}<span class="flex-1 px-1 font-medium">Global admin</span>{:else}
						<Select class="max-w-56" label="Team" options={[['', 'No team'], [NAMED, 'Named after the group'], ...teams(r.org).map((t) => [t.id, t.name] as const)]} value={r.team} onchange={(v) => { r.team = v; if (r.role !== 'admin') r.role = 'member'; }} />
						<Select class="max-w-48" label="Role" options={[['member', r.team ? 'Team member' : 'Member'], ...(r.team ? [] : roles.map((c) => [c.id, c.name] as const)), ['admin', r.team ? 'Team admin' : 'Organization admin']]} value={r.role} onchange={(v) => (r.role = v)} />
						{/if}
						<span class="flex">
							<button type="button" class="icon-btn" disabled={i === 0} aria-label="Move up" title="Move up" onclick={() => move(i, -1)}><ArrowUp size={16} /></button>
							<button type="button" class="icon-btn" disabled={i === rows.length - 1} aria-label="Move down" title="Move down" onclick={() => move(i, 1)}><ArrowDown size={16} /></button>
							<button type="button" class="icon-btn" aria-label="Remove this rule" title="Remove" onclick={() => rows.splice(i, 1)}><X size={16} /></button>
						</span>
					</div>
				{:else}<p class="text-warn">Without a rule, only people you add by hand can sign in.</p>{/each}
			</div>
			{#if rows.some((r) => r.team === NAMED)}<p class="hint mt-2">A team is made for each matching group when its first member signs in, or an existing team with that name is used. New teams have no limits of their own.{#if rows.some((r) => r.team === NAMED && r.group.trim() === '*')}{' '}<span class="text-warn">With <code>*</code>, that is every group someone has, whatever it is for.</span>{/if}</p>{/if}
			{#if rows.some((r) => r.org === INSTALL)}<p class="warning mt-2">Global admins can change everything in every organization. Whoever can put people in {rows.filter((r) => r.org === INSTALL).map((r) => r.group.trim() || 'that group').join(', ')} at the provider decides who they are. The group's exact name is needed, without <code>*</code>.</p>{/if}
			<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => rows.push(blank())}><Plus size={14} />Add rule</button>
		</fieldset>

		<details bind:open={trying}>
			<summary class="cursor-pointer font-medium">Try the rules</summary>
			<div class="mt-3 space-y-3">
				<p class="text-muted">Paste an ID token or its claims, or save and sign in at the provider to fetch your own. Neither changes anyone's access.</p>
				<textarea class="field h-36 font-mono text-xs" aria-label="ID token or claims" spellcheck="false" placeholder={'{ "email": "ada@example.com", "email_verified": true, "groups": ["engineering"] }'} bind:value={sample}></textarea>
				<button type="button" class="btn" disabled={busy} onclick={signIn}>Save and test sign-in</button>
				{#if problem}<p class="text-danger" role="alert">{problem}</p>{/if}
				{#if result}
					<dl class="grid gap-x-4 gap-y-1.5 rounded-lg bg-page p-3 sm:grid-cols-[auto_1fr]" aria-live="polite">
						<dt class="text-muted">Groups</dt><dd class="break-words">{result.groups.join(', ') || (result.found ? 'None' : `None. There is no “${claim}” in these claims`)}</dd>
						<dt class="text-muted">Gets</dt>
						<dd>
							{#if result.places.install}<span class="block">All organizations: global admin</span>{/if}
							{#each result.places.orgs as o (o.org_id)}<span class="block">{orgName(o.org_id)}: {roleName(o.role, o.role_id)}</span>{:else}{#if !result.places.install}Nothing{/if}{/each}
							{#each result.places.teams as t (t.team_id)}<span class="block">{orgName(t.org_id)}, team {teams(t.org_id).find((x) => x.id === t.team_id)?.name}: {teamRole(t.role)}</span>{/each}
							{#each result.places.new_teams as t (t.org_id + t.name)}<span class="block">{orgName(t.org_id)}, new team {t.name}: {teamRole(t.role)}</span>{/each}
						</dd>
					</dl>
					{#each result.problems as p (p)}<p class="warning flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" />{p}</p>{:else}<p class="flex items-center gap-2 text-accent"><CircleCheck size={16} />They could sign in.</p>{/each}
				{/if}
			</div>
		</details>

		<details open={trust || !!domains || issuer.includes('accounts.google.com')}>
			<summary class="cursor-pointer font-medium">More settings</summary>
			<div class="mt-3 space-y-4">
				<div class="grid gap-4 sm:grid-cols-2">
					<div><label class="label" for="c-claim">Claim with the groups</label><input id="c-claim" class="field" aria-describedby="c-claim-hint" bind:value={claim} /><p class="hint" id="c-claim-hint">Dots go deeper, as in <code>realm_access.roles</code>.</p></div>
					<div><label class="label" for="c-scopes">Scopes</label><input id="c-scopes" class="field" required aria-describedby="c-scopes-hint" bind:value={scopes} /><p class="hint" id="c-scopes-hint">Some providers only send groups when <code>groups</code> is added here.</p></div>
				</div>
				<div><label class="label" for="c-domains">Email domains</label><input id="c-domains" class="field" placeholder="Any" aria-describedby="c-domains-hint" bind:value={domains} /><p class="hint" id="c-domains-hint">Only people with an address from these may sign in, such as <code>example.com</code>. Required for Google.</p></div>
				<label class="flex items-start gap-2">
					<input type="checkbox" class="mt-1" bind:checked={trust} aria-describedby="c-trust-hint" />
					<span><span class="font-medium">Trust its email addresses</span><span class="hint block" id="c-trust-hint">Needed when the provider does not say that it checked them, as with Entra ID. Only do this if people cannot choose their own address there: whoever has the address of someone here can sign in as them. Global admins are safe from this, unless a rule here gives them that role.</span></span>
				</label>
			</div>
		</details>
		<label class="flex items-center gap-2"><input type="checkbox" bind:checked={enabled} /><span class="font-medium">Show it on the sign-in page</span></label>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={onclose}>Cancel</button><button class="btn btn-primary" disabled={busy}>{start ? 'Save changes' : 'Add connection'}</button></div>
	</form>
</Modal>
