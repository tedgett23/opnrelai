<script lang="ts">
	// Which organizations have a provider, route or MCP server. With only one, there is nothing to choose.
	import type { Place, UsedBy } from '#lib/api.ts';
	/** `limited` is for those who may only decide for their own organization. */
	let { places: orgs, limited, value = $bindable() }: { places: Place[]; limited: boolean; value: UsedBy } = $props();
	const pick = (org: string, on: boolean) => (value.orgs = on ? [...value.orgs, org] : value.orgs.filter((o) => o !== org));
	const uid = $props.id();
</script>

{#if !limited && (orgs.length > 1 || !(value.everyone || value.orgs.length))}
	<fieldset>
		<legend class="label">Used by</legend>
		<label class="flex items-center gap-2"><input type="radio" name="used-{uid}" checked={value.everyone} onchange={() => (value.everyone = true)} />Every organization</label>
		<label class="mt-1.5 flex items-center gap-2"><input type="radio" name="used-{uid}" checked={!value.everyone} onchange={() => (value.everyone = false)} />Only these organizations</label>
		{#if !value.everyone}
			<div class="mt-2 max-h-64 space-y-2 overflow-y-auto rounded-lg border border-line p-3">
				{#each orgs as o (o.id)}
					<label class="flex items-center gap-2"><input type="checkbox" checked={value.orgs.includes(o.id)} onchange={(e) => pick(o.id, e.currentTarget.checked)} /><span class="min-w-0 wrap-anywhere">{o.name}</span></label>
				{/each}
			</div>
			{#if !value.orgs.length}<p class="mt-1 text-xs text-warn">Nobody can use it yet.</p>{/if}
		{/if}
		<p class="hint">Which teams may use it is up to the access policies of each organization.</p>
	</fieldset>
{/if}
