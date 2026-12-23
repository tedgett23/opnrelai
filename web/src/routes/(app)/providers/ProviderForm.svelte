<script lang="ts">
	import { api, message, SENSITIVE, type Kind, type Place, type Provider, type UsedBy } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import UsedByEdit from '#lib/components/UsedBy.svelte';
	import Select from '#lib/components/Select.svelte';
	import { Plus, TriangleAlert, X } from '@lucide/svelte';
	let { provider, places, limited, onclose, onsaved }: {
		places: Place[]; limited: boolean;
		provider: Provider | null;
		onclose: () => void;
		onsaved: (warning: string | null) => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	const start = provider;
	const KINDS: { value: Kind; label: string; also?: string; always?: boolean }[] = [
		{ value: 'anthropic', label: 'Anthropic', also: 'claude' },
		{ value: 'bedrock', label: 'AWS Bedrock', also: 'amazon' },
		{ value: 'azure', label: 'Azure', also: 'microsoft foundry openai' },
		{ value: 'cerebras', label: 'Cerebras' },
		{ value: 'deepinfra', label: 'DeepInfra', also: 'deep infra' },
		{ value: 'deepseek', label: 'DeepSeek', also: 'deep seek' },
		{ value: 'fireworks', label: 'Fireworks AI' },
		{ value: 'gemini', label: 'Google Gemini' },
		{ value: 'groq', label: 'Groq' },
		{ value: 'mistral', label: 'Mistral' },
		{ value: 'ollama', label: 'Ollama', also: 'local' },
		{ value: 'openai', label: 'OpenAI', also: 'gpt open ai' },
		{ value: 'openrouter', label: 'OpenRouter', also: 'open router' },
		{ value: 'together', label: 'Together AI' },
		{ value: 'xai', label: 'xAI', also: 'grok' },
		{ value: 'custom', label: 'Custom (OpenAI-compatible)', always: true }
	];
	const URLS: Partial<Record<Kind, [label: string, example: string, hint: string]>> = {
		azure: ['Endpoint', 'https://my-resource.openai.azure.com', 'From the resource in the Azure portal.'],
		ollama: ['Address', 'http://10.0.0.5:11434', 'As seen from the server OpnRelAI runs on.'],
		custom: ['Base URL', 'http://10.0.0.5:8000/v1', 'Anything that speaks the OpenAI API.']
	};
	// svelte-ignore state_referenced_locally
	let usedBy = $state<UsedBy>(start ? { ...start.used_by, places: [...start.used_by.places] } : limited ? { everyone: false, places: [{ org_id: places[0].id, team_id: null }] } : { everyone: true, places: [] });
	let kind = $state<Kind>(start?.kind ?? 'openai');
	let name = $state(start?.name ?? 'openai');
	let baseUrl = $state(start?.base_url ?? '');
	let region = $state('us-east-1');
	let models = $state(start?.models.join('\n') ?? '');
	const url = $derived(URLS[kind] ?? URLS.custom!);
	const keyless = $derived(kind === 'custom' || kind === 'ollama');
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
		if (k === kind) return;
		// Follow the type until the name has been edited.
		if (name === '' || KINDS.some((o) => o.value === name)) name = k === 'custom' ? '' : k;
		kind = k;
		baseUrl = '';
		models = '';
	}
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		const body = { name, used_by: usedBy, keys: keys.filter((k) => k.id || k.key.trim()).map(({ id, key, weight }) => ({ id, key, weight })), forward_headers: list, acknowledge_sensitive: acknowledged, models: models.split(/[\n,]+/).map((m) => m.trim()).filter(Boolean) };
		try {
			if (start) {
				await api(`/providers/${start.id}`, 'PATCH', { ...body, base_url: baseUrl });
				onsaved(null);
			} else {
				const res = await api<{ warning: string | null }>('/providers', 'POST', { ...body, kind, base_url: kind === 'bedrock' ? `https://bedrock-mantle.${region.trim()}.api.aws/v1` : baseUrl });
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
			<div>
				<label class="label" for="p-kind">Type</label>
				<Select id="p-kind" options={KINDS} value={kind} onchange={choose} />
			</div>
		{/if}
		<div>
			<label class="label" for="p-name">Name</label>
			<input id="p-name" class="field" required maxlength="63" placeholder="local-vllm" aria-describedby="p-name-hint" bind:value={name} />
			<p class="hint" id="p-name-hint">Apps ask for models as <code>{name || 'name'}/model</code>.</p>
		</div>
		{#if start || URLS[kind]}
			<div>
				<label class="label" for="p-url">{start ? 'Base URL' : url[0]}</label>
				<input id="p-url" class="field" type="url" required placeholder={url[1]} aria-describedby={start ? undefined : 'p-url-hint'} bind:value={baseUrl} />
				{#if !start}<p class="hint" id="p-url-hint">{url[2]}</p>{/if}
			</div>
		{:else if kind === 'bedrock'}
			<div>
				<label class="label" for="p-region">Region</label>
				<input id="p-region" class="field" required pattern="[a-z0-9\-]+" aria-describedby="p-region-hint" bind:value={region} />
				<p class="hint" id="p-region-hint">Create an Amazon Bedrock API key for this region in the AWS console.</p>
			</div>
		{/if}
		{#if kind === 'azure' || kind === 'custom'}
			<div>
				<label class="label" for="p-models">{kind === 'azure' ? 'Deployments' : 'Models'}{#if kind === 'custom'}{' '}<span class="font-normal text-muted">(optional)</span>{/if}</label>
				<textarea id="p-models" class="field h-auto py-2" rows="3" required={kind === 'azure'} aria-describedby="p-models-hint" bind:value={models}></textarea>
				<p class="hint" id="p-models-hint">{kind === 'azure' ? 'One name per line. Azure does not list them. Prices are found if a deployment has the name of its model.' : 'One name per line, if the endpoint cannot list them itself.'}</p>
			</div>
		{/if}
		<UsedByEdit {places} {limited} bind:value={usedBy} />
		<fieldset>
			<legend class="label">API keys</legend>
			<div class="space-y-2">
				{#each keys as k, i (k.n)}
					<div class="flex items-center gap-2">
						{#if k.id}<span class="field min-w-0 flex-1 bg-page text-muted">Stored key {k.hint}</span>
						{:else}<input class="field min-w-0 flex-1" type="password" autocomplete="off" aria-label="API key" placeholder={keyless ? 'Optional' : 'Paste the key'} bind:value={k.key} />{/if}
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
