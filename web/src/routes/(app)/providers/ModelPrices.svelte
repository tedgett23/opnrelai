<script lang="ts">
	import { api, message, type Model, type Price, type Provider } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { Pencil, Plus } from '@lucide/svelte';
	let { provider, onclose }: { provider: Provider; onclose: () => void } = $props();

	let models = $state<Model[] | null>(null);
	let q = $state(''), error = $state('');
	type Form = { model: string; isNew: boolean; custom: boolean; first: boolean; input: number | null; output: number | null; cache_read: number | null; cache_write: number | null };
	let form = $state<Form | null>(null);

	const LIMIT = 200;
	const found = $derived((models ?? []).filter((m) => m.model.toLowerCase().includes(q.trim().toLowerCase())));
	const usd = (n: number | undefined) => (n === undefined ? '–' : n.toLocaleString('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 6 }));

	async function load() {
		try {
			models = await api<Model[]>(`/providers/${provider.id}/models`);
		} catch (e) {
			error = message(e);
		}
	}
	load();

	function edit(m: Model | null) {
		error = '';
		const p = m?.price;
		form = { model: m?.model ?? '', isNew: !m, custom: m?.source === 'custom', first: m?.first ?? false, input: p?.input ?? null, output: p?.output ?? null, cache_read: p?.cache_read ?? null, cache_write: p?.cache_write ?? null };
	}
	async function save(price: Price | null) {
		if (!form) return;
		error = '';
		try {
			await api(`/providers/${provider.id}/models`, 'PUT', { model: form.model, price, first: form.first });
			form = null;
			await load();
		} catch (e) {
			error = message(e);
		}
	}
	function submit(e: SubmitEvent) {
		e.preventDefault();
		if (!form) return;
		save({ input: form.input ?? 0, output: form.output ?? 0, cache_read: form.cache_read ?? undefined, cache_write: form.cache_write ?? undefined });
	}
	const FIELDS = [['input', 'Input', true], ['output', 'Output', true], ['cache_read', 'Cache read', false], ['cache_write', 'Cache write', false]] as const;
</script>

<Modal title="Models from {provider.name}" {onclose} wide>
	{#if form}
		<form onsubmit={submit} class="space-y-4">
			<div><label class="label" for="m-name">Model</label><input id="m-name" class="field" required readonly={!form.isNew} bind:value={form.model} /></div>
			<fieldset>
				<legend class="label">Price in USD per million tokens</legend>
				<div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
					{#each FIELDS as [key, label, required] (key)}
						<label><span class="text-xs text-muted">{label}</span><input class="field" type="number" min="0" step="any" {required} bind:value={form[key]} /></label>
					{/each}
				</div>
				<p class="hint">Without cache prices, cached tokens cost the same as input. Changes apply to new requests.</p>
			</fieldset>
			<label class="flex cursor-pointer items-start gap-3"><input class="mt-0.5" type="checkbox" bind:checked={form.first} /><span>Use this even when the provider reports a cost<span class="hint block">Some providers, such as OpenRouter, say what each request cost. That is normally used instead of your price.</span></span></label>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<div class="flex flex-wrap justify-end gap-2">
				{#if form.custom}<button type="button" class="btn mr-auto" onclick={() => save(null)}>Use the standard price</button>{/if}
				<button type="button" class="btn" onclick={() => (form = null)}>Cancel</button><button class="btn btn-primary">Save price</button>
			</div>
		</form>
	{:else}
		<div class="mb-3 flex gap-2">
			<input class="field" type="search" placeholder="Find a model" aria-label="Find a model" bind:value={q} />
			{#if provider.can_edit}<button class="btn" onclick={() => edit(null)}><Plus size={14} />Price another model</button>{/if}
		</div>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		{#if models && found.length}
			<div class="relative max-h-96 overflow-y-auto rounded-md border border-line">
				<table class="w-full">
					<thead><tr><th>Model</th><th class="text-right">Input</th><th class="text-right">Output</th><th><span class="sr-only">Edit</span></th></tr></thead>
					<tbody class="tabular-nums">
						{#each found.slice(0, LIMIT) as m (m.model)}
							<tr>
								<td class="py-2 font-mono text-xs break-all">{m.model}{#if m.source === 'custom'}<span class="ml-2 font-sans text-muted">Your price{m.first ? ', always used' : ''}</span>{:else if m.source === 'list'}<span class="ml-2 font-sans text-muted">Public price list</span>{/if}</td>
								<td class="py-2 text-right">{usd(m.price?.input)}</td><td class="py-2 text-right">{usd(m.price?.output)}</td>
								<td class="py-2 text-right">{#if provider.can_edit}<button class="icon-btn" onclick={() => edit(m)} aria-label="Edit the price of {m.model}" title="Edit price"><Pencil size={14} /></button>{/if}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
			<p class="hint">USD per million tokens. Models and prices are refreshed daily.{#if found.length > LIMIT} Showing {LIMIT} of {found.length}. Search to narrow the list.{/if}</p>
		{:else if models}
			<p class="py-8 text-center text-muted">{models.length ? 'No models match.' : 'This provider has not listed any models. You can still use them by name.'}</p>
		{/if}
		<div class="mt-5 text-right"><button class="btn" onclick={onclose}>Close</button></div>
	{/if}
</Modal>
