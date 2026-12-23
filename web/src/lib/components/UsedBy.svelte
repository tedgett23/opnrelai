<script lang="ts">
	// Who may use a provider, route or MCP server: everyone, or some organizations or teams.
	import type { Place, UsedBy } from '#lib/api.ts';
	import Select from './Select.svelte';
	/** `limited` is for those who may only decide for their own organization. */
	let { places: orgs, limited, value = $bindable() }: { places: Place[]; limited: boolean; value: UsedBy } = $props();

	const single = $derived(orgs.length === 1);
	const before: Record<string, string[] | null> = {};
	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	for (const { org_id, team_id } of value.places) before[org_id] = team_id ? [...(before[org_id] ?? []), team_id] : null;
	/** What is ticked, by organization: null for all of it, or some of its teams. */
	let picked = $state(before);
	// All of the only organization is everyone there is.
	const everyone = $derived(value.everyone || (single && picked[orgs[0].id] === null));
	const chosen = $derived(orgs.filter((o) => o.id in picked));
	function store() {
		value.places = chosen.flatMap((o) => (picked[o.id] ?? [null]).map((team_id) => ({ org_id: o.id, team_id })));
	}
	function limit() {
		value.everyone = false;
		// With one organization, there are only teams to choose.
		if (single && !picked[orgs[0].id]) picked[orgs[0].id] = [];
		store();
	}
	function open() {
		if (limited) pick(orgs[0].id, true);
		else value.everyone = true;
	}
	function pick(org: string, on: boolean) {
		if (on) picked[org] = null;
		else delete picked[org];
		store();
	}
	function pickTeam(org: string, team: string, on: boolean) {
		const rest = (picked[org] ?? []).filter((t) => t !== team);
		picked[org] = on ? [...rest, team] : rest;
		store();
	}
	const uid = $props.id();
</script>

{#snippet teams(o: Place)}
	{#each o.teams as t (t.id)}
		<label class="flex items-center gap-2"><input type="checkbox" checked={picked[o.id]?.includes(t.id)} onchange={(e) => pickTeam(o.id, t.id, e.currentTarget.checked)} /><span class="min-w-0 break-words">{t.name}</span></label>
	{/each}
{/snippet}

<!-- With one organization and no teams, there is nobody to leave out. -->
{#if !single || orgs[0].teams.length || !everyone}
	<fieldset>
		<legend class="label">Used by</legend>
		<label class="flex items-center gap-2"><input type="radio" name="used-{uid}" checked={everyone} onchange={open} />{single ? 'Everyone' : 'Every organization'}</label>
		<label class="mt-1.5 flex items-center gap-2"><input type="radio" name="used-{uid}" checked={!everyone} onchange={limit} />{single ? 'Only these teams' : 'Only these organizations'}</label>
		{#if !everyone}
			<div class="mt-2 max-h-64 space-y-2 overflow-y-auto rounded-md border border-line p-3">
				{#if single}
					{@render teams(orgs[0])}
				{:else}
					{#each orgs as o (o.id)}
						<div class="flex min-h-9 flex-wrap items-center gap-x-3 gap-y-1">
							<label class="flex min-w-0 flex-1 items-center gap-2"><input type="checkbox" checked={o.id in picked} onchange={(e) => pick(o.id, e.currentTarget.checked)} /><span class="min-w-0 break-words">{o.name}</span></label>
							{#if o.id in picked && (o.teams.length || picked[o.id])}
								<Select class="w-44" label="Who in {o.name}" options={[['all', 'Everyone in it'], ['teams', 'Only these teams']]} value={picked[o.id] ? 'teams' : 'all'} onchange={(v) => { picked[o.id] = v === 'all' ? null : (picked[o.id] ?? []); store(); }} />
							{/if}
						</div>
						{#if picked[o.id]}
							<div class="ml-6 space-y-2" role="group" aria-label="Teams in {o.name}">
								{@render teams(o)}
								{#if !picked[o.id]?.length}<p class="text-xs text-warn">Choose at least one team, or nobody in {o.name} gets it.</p>{/if}
							</div>
						{/if}
					{/each}
				{/if}
			</div>
			{#if !value.places.length}<p class="mt-1 text-xs text-warn">Nobody can use it yet.</p>{/if}
		{/if}
	</fieldset>
{/if}
