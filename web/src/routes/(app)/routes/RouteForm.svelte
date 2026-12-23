<script lang="ts">
	import { api, message, share, type Model, type OrgRef, type Provider, type Route } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import OrgSelect from '#lib/components/OrgSelect.svelte';
	import Select from '#lib/components/Select.svelte';
	import { Plus, X } from '@lucide/svelte';
	let { route, providers: all, orgs, onclose, onsaved }: { route: Route | null; orgs: OrgRef[]; providers: Provider[]; onclose: () => void; onsaved: () => void } = $props();

	// svelte-ignore state_referenced_locally
	let orgId = $state<string | null>(route?.org_id ?? null);
	// A route shared by every org cannot lead to a provider that belongs to one.
	const providers = $derived(all.filter((p) => !p.org_id || p.org_id === orgId));
	type Row = { id: number; provider_id: string; model: string; weight: number };
	let next = 0;
	// svelte-ignore state_referenced_locally
	const first = providers[0]?.id ?? '';
	const blank = (): Row => ({ id: next++, provider_id: first, model: '', weight: 1 });

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	const start = route;
	let name = $state(start?.name ?? '');
	let steps = $state<{ id: number; rows: Row[] }[]>(
		start
			? [...new Set(start.targets.map((t) => t.tier))].map((tier) => ({
					id: next++,
					rows: start.targets.filter((t) => t.tier === tier).map((t) => ({ id: next++, provider_id: t.provider_id, model: t.model, weight: t.weight }))
				}))
			: [{ id: next++, rows: [blank()] }]
	);
	let error = $state(''), busy = $state(false);

	let models = $state<Record<string, string[]>>({});
	$effect(() => {
		for (const id of new Set(steps.flatMap((s) => s.rows.map((r) => r.provider_id)))) {
			if (!id || id in models) continue;
			models[id] = [];
			// Only for suggestions, so a failure just means typing the name.
			api<Model[]>(`/providers/${id}/models`).then((list) => (models[id] = list.map((m) => m.model)), () => {});
		}
	});

	const total = (rows: Row[]) => rows.reduce((n, r) => n + (r.weight || 0), 0);
	function remove(step: number, row: number) {
		steps[step].rows.splice(row, 1);
		if (!steps[step].rows.length) steps.splice(step, 1);
	}
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		// The one chosen may belong to another organization than the route does now.
		if (steps.some((s) => s.rows.some((r) => !providers.some((p) => p.id === r.provider_id)))) {
			error = 'Choose a provider for each model.';
			return;
		}
		busy = true;
		error = '';
		const targets = steps.flatMap((s, tier) => s.rows.map(({ provider_id, model, weight }) => ({ provider_id, model, weight, tier })));
		try {
			await api(start ? `/routes/${start.id}` : '/routes', start ? 'PUT' : 'POST', { name, targets, org_id: orgId });
			onsaved();
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<Modal title={start ? `Edit ${start.name}` : 'Add route'} {onclose} wide>
	<form onsubmit={submit} class="space-y-5">
		<div>
			<label class="label" for="r-name">Model name</label>
			<input id="r-name" class="field" required maxlength="200" pattern="\S+" title="No spaces" placeholder="fast" aria-describedby="r-hint" bind:value={name} />
			<p class="hint" id="r-hint">Apps ask for this name. If it matches a provider's model, the route wins.</p>
		</div>
		{#if !start && orgs.length > 1}
			<div><label class="label" for="org">Used by</label><OrgSelect id="org" {orgs} value={orgId} onchange={(v) => (orgId = v)} /></div>
		{/if}
		{#each steps as step, s (step.id)}
			<fieldset class="rounded-md border border-line p-3">
				<legend class="px-1 font-medium">{s === 0 ? 'Try first' : 'If that fails'}</legend>
				<div class="space-y-2">
					{#each step.rows as row, r (row.id)}
						<div class="flex flex-wrap items-center gap-2">
							<Select class="max-w-56" label="Provider" placeholder="Choose a provider" options={providers.map((p) => [p.id, p.enabled ? p.name : `${p.name} (off)`] as const)} value={row.provider_id} onchange={(v) => (row.provider_id = v)} />
							<Select class="min-w-40 flex-1" free required label="Model" placeholder="Model" options={(models[row.provider_id] ?? []).map((m) => [m, m] as const)} value={row.model} onchange={(v) => (row.model = v)} />
							{#if step.rows.length > 1}
								<label class="flex items-center gap-1.5 text-muted">Weight<input class="field w-16 px-2" type="number" min="1" max="1000" required bind:value={row.weight} /></label>
								<span class="w-12 text-right text-muted tabular-nums">{share(row.weight, total(step.rows))}</span>
							{/if}
							{#if steps.length > 1 || step.rows.length > 1}<button type="button" class="icon-btn" aria-label="Remove target" onclick={() => remove(s, r)}><X size={16} /></button>{/if}
						</div>
					{/each}
				</div>
				<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => step.rows.push(blank())}><Plus size={14} />Split traffic with another model</button>
			</fieldset>
		{/each}
		<button type="button" class="btn" onclick={() => steps.push({ id: next++, rows: [blank()] })}><Plus size={14} />Add fallback</button>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={onclose}>Cancel</button><button class="btn btn-primary" disabled={busy}>{start ? 'Save changes' : 'Add route'}</button></div>
	</form>
</Modal>
