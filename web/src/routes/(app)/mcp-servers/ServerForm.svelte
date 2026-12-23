<script lang="ts">
	import { api, message, SENSITIVE, type McpAuth, type McpServer, type Place, type UsedBy } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import UsedByEdit from '#lib/components/UsedBy.svelte';
	import { Plus, TriangleAlert, X } from '@lucide/svelte';
	let { server, places, limited, onclose, onsaved }: {
		places: Place[]; limited: boolean;
		server: McpServer | null;
		onclose: () => void;
		onsaved: (warning: string | null) => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	const start = server;
	const AUTH: [McpAuth, string, string][] = [
		['none', 'None', 'Anyone who can reach it may use it'],
		['headers', 'Fixed headers', 'Such as an API key, the same for everyone'],
		['shared', 'Shared account', 'You sign in once with OAuth, for everyone'],
		['personal', 'Personal accounts', 'Each person signs in with OAuth']
	];
	// svelte-ignore state_referenced_locally
	let usedBy = $state<UsedBy>(start ? { ...start.used_by, places: [...start.used_by.places] } : limited ? { everyone: false, places: [{ org_id: places[0].id, team_id: null }] } : { everyone: true, places: [] });
	let name = $state(start?.name ?? ''), url = $state(start?.url ?? '');
	let auth = $state<McpAuth>(start?.auth ?? 'none');
	type Row = { n: number; name: string; value: string; stored: boolean };
	let next = 0;
	const blank = (): Row => ({ n: next++, name: '', value: '', stored: false });
	const stored: Row[] = start?.header_names.map((name) => ({ n: next++, name, value: '', stored: true })) ?? [];
	let fixed = $state<Row[]>(stored.length ? stored : [{ ...blank(), name: 'Authorization' }]);
	let clientId = $state(start?.client_id ?? ''), clientSecret = $state('');
	let headers = $state(start?.forward_headers.join(', ') ?? '');
	let codeMode = $state(start?.code_mode ?? false);
	let acknowledged = $state(false);
	let error = $state(''), busy = $state(false);

	const oauth = $derived(auth === 'shared' || auth === 'personal');
	const list = $derived(headers.split(/[\s,]+/).map((h) => h.toLowerCase()).filter(Boolean));
	const risky = $derived(list.filter((h) => SENSITIVE.includes(h) && !start?.forward_headers.includes(h)));
	const moved = $derived(start && start.connected > 0 && (url !== start.url || auth !== start.auth));
	const redirect = `${location.origin}/api/mcp/callback`;

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		const body = {
			name, url, auth, used_by: usedBy,
			...(auth === 'headers' && { headers: fixed.filter((h) => h.name.trim()).map((h) => ({ name: h.name, value: h.value || null })) }),
			...(oauth && { client_id: clientId, client_secret: clientSecret || null }),
			code_mode: codeMode, forward_headers: list, acknowledge_sensitive: acknowledged
		};
		try {
			const res = await api<{ warning: string | null }>(start ? `/mcp/servers/${start.id}` : '/mcp/servers', start ? 'PATCH' : 'POST', body);
			onsaved(res.warning);
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<Modal title={start ? `Edit ${start.name}` : 'Add MCP server'} {onclose}>
	<form onsubmit={submit} class="space-y-4">
		<div>
			<label class="label" for="s-name">Name</label>
			<input id="s-name" class="field" required maxlength="31" pattern="[a-z0-9][a-z0-9\-]*" title="Lowercase letters, numbers and dashes" placeholder="github" aria-describedby="s-name-hint" bind:value={name} />
			<p class="hint" id="s-name-hint">{#if codeMode}Scripts call its tools as <code>{(name || 'name').replaceAll('-', '_')}.tool()</code>.{:else}Its tools are called <code>{name || 'name'}__tool</code>.{/if}</p>
		</div>
		<div><label class="label" for="s-url">Address</label><input id="s-url" class="field" type="url" required placeholder="https://example.com/mcp" aria-describedby="s-url-hint" bind:value={url} /><p class="hint" id="s-url-hint">The server must use streamable HTTP. Every MCP version since 2025-03-26 works.</p></div>
		<UsedByEdit {places} {limited} bind:value={usedBy} />
		<fieldset class="grid gap-2 sm:grid-cols-2">
			<legend class="label">Sign-in</legend>
			{#each AUTH as [value, label, hint] (value)}
				<label class="cursor-pointer rounded-md border border-line p-3 has-checked:border-accent has-focus-visible:outline-2 has-focus-visible:outline-accent">
					<input class="sr-only" type="radio" name="auth" {value} bind:group={auth} />
					<span class="block font-medium">{label}</span><span class="text-xs text-muted">{hint}</span>
				</label>
			{/each}
		</fieldset>
		{#if moved}<p class="warning">Connected accounts are forgotten when the address or the sign-in changes.</p>{/if}
		{#if auth === 'headers'}
			<fieldset>
				<legend class="label">Headers</legend>
				<div class="space-y-2">
					{#each fixed as h, i (h.n)}
						<div class="flex items-center gap-2">
							<input class="field min-w-0 flex-1" aria-label="Header name" required placeholder="Authorization" readonly={h.stored} bind:value={h.name} />
							<input class="field min-w-0 flex-[2]" type="password" autocomplete="off" aria-label="Header value" required={!h.stored} placeholder={h.stored ? 'Stored. Type to replace it' : 'Bearer …'} bind:value={h.value} />
							{#if fixed.length > 1}<button type="button" class="icon-btn" aria-label="Remove this header" onclick={() => fixed.splice(i, 1)}><X size={16} /></button>{/if}
						</div>
					{/each}
				</div>
				<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => fixed.push(blank())}><Plus size={14} />Add another header</button>
			</fieldset>
		{:else if oauth}
			<p class="text-muted">{auth === 'shared' ? 'After saving, choose Connect in the list to sign in.' : 'People connect their account under MCP tools, and use a personal key. Keys that belong to a team or the organization do not see this server.'}</p>
			<details open={!!clientId}>
				<summary class="cursor-pointer font-medium">OAuth client</summary>
				<div class="mt-3 space-y-3">
					<p class="text-muted">Most servers need nothing here. For the others, register an app with this redirect address: <code class="break-all">{redirect}</code></p>
					<div><label class="label" for="s-client">Client ID</label><input id="s-client" class="field" autocomplete="off" placeholder="Registered automatically" bind:value={clientId} /></div>
					{#if clientId}<div><label class="label" for="s-secret">Client secret</label><input id="s-secret" class="field" type="password" autocomplete="off" placeholder={start?.has_client_secret && clientId === start.client_id ? 'Stored. Type to replace it' : 'Optional'} bind:value={clientSecret} /></div>{/if}
				</div>
			</details>
		{/if}
		<label class="flex items-start gap-2">
			<input type="checkbox" class="mt-1" bind:checked={codeMode} aria-describedby="s-code-hint" />
			<span><span class="font-medium">Code mode</span><span class="hint block" id="s-code-hint">Apps get four tools to look up this server's tools and call them from a short script, instead of a list of them all. Saves tokens when there are many. Apps that ask before each tool call only ask once per script.</span></span>
		</label>
		<details open={list.length > 0}>
			<summary class="cursor-pointer font-medium">Header forwarding</summary>
			<div class="mt-3 space-y-3">
				<div>
					<label class="label" for="s-headers">Headers to forward</label>
					<input id="s-headers" class="field" placeholder="x-request-id" aria-describedby="s-headers-hint" bind:value={headers} />
					<p class="hint" id="s-headers-hint">Sent to this server as received from the app. Others are dropped.</p>
				</div>
				{#if risky.length}
					<div class="warning space-y-2">
						<p class="flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" /><span>
							Callers' own <strong>{risky.join(', ')}</strong> values will be sent to this server, which can then act as those callers. Only do this for a server you trust.
							{#if risky.includes('authorization')}A forwarded <code>Authorization</code> replaces the sign-in chosen above, so callers must send their OpnRelAI key in <code>x-opnrelai-key</code>.{/if}
						</span></p>
						<label class="flex items-center gap-2 font-medium"><input type="checkbox" required bind:checked={acknowledged} />I understand, forward them</label>
					</div>
				{/if}
			</div>
		</details>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2">
			<button type="button" class="btn" onclick={onclose}>Cancel</button>
			<button class="btn btn-primary" disabled={busy}>{start ? 'Save changes' : 'Add server'}</button>
		</div>
	</form>
</Modal>
