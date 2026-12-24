<script lang="ts">
	// Which team a personal key's budget comes from. With only one team, there is nothing to choose.
	import Select from '#lib/components/Select.svelte';
	let { teams, value, onchange }: { teams: { id: string; name: string }[]; value: string | null; onchange: (team: string | null) => void } = $props();
	const name = $derived(teams.find((t) => t.id === value)?.name);
	const uid = $props.id();
</script>

{#if teams.length > 1}
	<div>
		<label class="label" for="paid-{uid}">Paid for by</label>
		<Select id="paid-{uid}" options={teams.map((t) => [t.id as string | null, t.name] as const)} {value} {onchange} />
		{#if name}<p class="hint">This key uses the budget and access policy of {name}, and its usage is tracked under {name}. It is deleted if you leave {name}.</p>{/if}
	</div>
{:else if name}<p class="hint">Paid for by your team, {name}: this key uses its budget and access policy, and its usage is tracked there. It is deleted if you leave {name}.</p>{/if}
