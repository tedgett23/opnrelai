<script lang="ts">
	import { api, message, SENSITIVE, type Kind, type OrgRef, type Provider } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { Plus, TriangleAlert, X } from '@lucide/svelte';
	let { provider, orgs, onclose, onsaved }: {
		orgs: OrgRef[];
		provider: Provider | null;
		onclose: () => void;
		onsaved: (warning: string | null) => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	const start = provider;
	const KINDS: [Kind, string, string][] = [
		['openai', 'OpenAI', 'api.openai.com'],
		['anthropic', 'Anthropic', 'api.anthropic.com'],
		['openrouter', 'OpenRouter', 'openrouter.ai'],
		['custom', 'Custom', 'Any OpenAI-compatible URL']
	];
	let orgId = $state<string | null>(null);
	let kind = $state<Kind>(start?.kind ?? 'openai');
	let name = $state(start?.name ?? 'openai');
	let baseUrl = $state(start?.base_url ?? '');
	type Row = { n: number; id?: string; hint?: string; key: string; weight: number };
	let next = 0;
	const stored: Row[] = start?.keys.map((k) => ({ n: next++, id: k.id, hint: k.hint, key: '', weight: k.weight })) ?? [];
	let keys = $state<Row[]>(stored.length ? stored : [{ n: next++, key: '', weight: 1 }]);
	let headers = $state(start?.forward_headers.join(', ') ?? '');
	let acknowledged = $state(false);
	let error = $state(''), busy = $state(false);

	const list = $derived(headers.split(/[\s,]+/).map((h) => h.toLowerCase()).filter(Boolean));
	const risky = $derived(list.filter((h) => SENSITIVE.includes(h) && !start?.forward_headers.includes(h)));

	function choose(k: Kind) {
		// Follow the type until the name has been edited.
		if (name === '' || KINDS.some(([kind]) => kind === name)) name = k === 'custom' ? '' : k;
		kind = k;
	}
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		const body = { name, keys: keys.filter((k) => k.id || k.key.trim()).map(({ id, key, weight }) => ({ id, key, weight })), forward_headers: list, acknowledge_sensitive: acknowledged };
		try {
			if (start) {
				await api(`/providers/${start.id}`, 'PATCH', { ...body, base_url: baseUrl });
				onsaved(null);
			} else {
				const res = await api<{ warning: string | null }>('/providers', 'POST', { ...body, org_id: orgId, kind, base_url: baseUrl });
				onsaved(res.warning);
			}
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<Modal title={start ? `Edit ${start.name}` : 'Add provider'} {onclose}>
	<form onsubmit={submit} class="space-y-4">
		{#if !start}
			<fieldset class="grid grid-cols-2 gap-2">
				<legend class="label">Type</legend>
				{#each KINDS as [value, label, hint] (value)}
					<label class="cursor-pointer rounded-md border border-line p-3 has-checked:border-accent has-focus-visible:outline-2 has-focus-visible:outline-accent">
						<input class="sr-only" type="radio" name="kind" {value} checked={kind === value} onchange={() => choose(value)} />
						<span class="block font-medium">{label}</span><span class="text-xs text-muted">{hint}</span>
					</label>
				{/each}
			</fieldset>
		{/if}
		<div>
			<label class="label" for="p-name">Name</label>
			<input id="p-name" class="field" required maxlength="63" placeholder="local-vllm" aria-describedby="p-name-hint" bind:value={name} />
			<p class="hint" id="p-name-hint">Apps ask for models as <code>{name || 'name'}/model</code>.</p>
		</div>
		{#if kind === 'custom' || start}
			<div><label class="label" for="p-url">Base URL</label><input id="p-url" class="field" type="url" required placeholder="http://10.0.0.5:8000/v1" bind:value={baseUrl} /></div>
		{/if}
		{#if !start && orgs.length > 1}
			<div><label class="label" for="org">Used by</label><select id="org" class="field" bind:value={orgId}><option value={null}>Every organization</option>{#each orgs as o (o.id)}<option value={o.id}>Only {o.name}</option>{/each}</select></div>
		{/if}
		<fieldset>
			<legend class="label">API keys</legend>
			<div class="space-y-2">
				{#each keys as k, i (k.n)}
					<div class="flex items-center gap-2">
						{#if k.id}<span class="field min-w-0 flex-1 bg-page text-muted">Stored key {k.hint}</span>
						{:else}<input class="field min-w-0 flex-1" type="password" autocomplete="off" aria-label="API key" placeholder={kind === 'custom' ? 'Optional' : 'Paste the key'} bind:value={k.key} />{/if}
						{#if keys.length > 1}<label class="flex items-center gap-1.5 text-muted">Weight<input class="field w-16 px-2" type="number" min="1" max="1000" required bind:value={k.weight} /></label>{/if}
						{#if k.id || keys.length > 1}<button type="button" class="icon-btn" aria-label="Remove this key" onclick={() => { keys.splice(i, 1); if (!keys.length) keys.push({ n: next++, key: '', weight: 1 }); }}><X size={16} /></button>{/if}
					</div>
				{/each}
			</div>
			<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => keys.push({ n: next++, key: '', weight: 1 })}><Plus size={14} />Add another key</button>
			{#if keys.length > 1}<p class="hint">Requests are shared between keys by weight. If one is rejected or rate limited, the next is tried.</p>{/if}
		</fieldset>
		<details open={list.length > 0}>
			<summary class="cursor-pointer font-medium">Header forwarding</summary>
			<div class="mt-3 space-y-3">
				<div>
					<label class="label" for="p-headers">Headers to forward</label>
					<input id="p-headers" class="field" placeholder="x-request-id, openai-beta" aria-describedby="p-headers-hint" bind:value={headers} />
					<p class="hint" id="p-headers-hint">Sent to this provider as received. Others are dropped, except the content type{kind === 'anthropic' ? ' and Anthropic version and beta headers' : ''}.</p>
				</div>
				{#if risky.length}
					<div class="warning space-y-2">
						<p class="flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" /><span>
							Callers' own <strong>{risky.join(', ')}</strong> values will be sent to this provider, which can then act as those callers. Only do this for a provider you trust.
							{#if risky.includes('authorization')}A forwarded <code>Authorization</code> replaces the key stored here, so callers must send their OpnRelAI key in <code>x-opnrelai-key</code>.{/if}
						</span></p>
						<label class="flex items-center gap-2 font-medium"><input type="checkbox" required bind:checked={acknowledged} />I understand, forward them</label>
					</div>
				{/if}
			</div>
		</details>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2">
			<button type="button" class="btn" onclick={onclose}>Cancel</button>
			<button class="btn btn-primary" disabled={busy}>{start ? 'Save changes' : 'Add provider'}</button>
		</div>
	</form>
</Modal>
