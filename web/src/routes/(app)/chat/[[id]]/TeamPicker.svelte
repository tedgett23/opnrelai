<script lang="ts">
	// Which team pays for the chat. Only for people in several.
	import Dropdown from '#lib/components/Dropdown.svelte';
	import { Check, Wallet } from '@lucide/svelte';
	let { teams, value, onpick }: { teams: { id: string; name: string }[]; value: string | null; onpick: (team: string) => void } = $props();
	let open = $state(false);
	const name = $derived(teams.find((t) => t.id === value)?.name ?? '');
</script>

<Dropdown label="Paid for by {name}" bind:open>
	{#snippet button()}<Wallet size={15} class="shrink-0 text-muted" /><span class="truncate text-muted"><span class="max-sm:hidden">Paid for by{' '}</span>{name}</span>{/snippet}
	<p class="px-4 pt-3 pb-1 font-medium">Paid for by</p>
	<div class="max-h-60 overflow-y-auto p-1.5">
		{#each teams as t (t.id)}
			<button type="button" class="option w-full text-left" aria-pressed={t.id === value} onclick={() => { open = false; onpick(t.id); }}><span class="min-w-0 wrap-anywhere">{t.name}</span>{#if t.id === value}<Check size={16} class="shrink-0 text-accent" />{/if}</button>
		{/each}
	</div>
	<p class="border-t border-line px-4 py-3 text-xs text-muted">This chat uses the budget and access policy of {name}, and its usage is tracked under {name}.</p>
</Dropdown>
