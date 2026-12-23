<script lang="ts">
	// Only offers what the model can do: a slider, or a switch.
	import type { Thinking } from '#lib/api.ts';
	import Dropdown from '#lib/components/Dropdown.svelte';
	import { Brain } from '@lucide/svelte';
	/** Null leaves it to the model. */
	let { thinking, effort = $bindable() }: { thinking: Thinking; effort: string | null } = $props();
	const names: Record<string, string> = { none: 'Off', on: 'On', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max' };
	const levels = $derived(thinking.levels);
	const now = $derived(effort ?? thinking.default);
	const simple = $derived(levels.includes('on'));
</script>

<Dropdown label={`Thinking: ${effort ? names[effort] : 'Default'}`} up>
	{#snippet button()}<Brain size={15} class={['shrink-0', effort ? 'text-accent' : 'text-muted']} /><span class={['truncate', effort ? 'text-accent' : 'text-muted']}><span class={effort ? 'max-sm:hidden' : ''}>Thinking</span>{#if effort}<span class="max-sm:hidden">{' · '}</span>{names[effort]}{/if}</span>{/snippet}
	<div class="p-4">
		{#if simple}
			<label class="flex cursor-pointer items-center gap-3"><span class="flex-1 font-medium">Think before answering</span><input type="checkbox" class="size-4" checked={now !== 'none'} onchange={(e) => (effort = e.currentTarget.checked ? null : 'none')} /></label>
		{:else}
			<div class="flex items-center justify-between"><span class="font-medium">Thinking</span><span class={effort ? 'text-accent' : 'text-muted'}>{names[now]}{effort ? '' : ' (default)'}</span></div>
			<input type="range" class="mt-3 block w-full cursor-pointer" style="accent-color: var(--accent)" min="0" max={levels.length - 1} step="1" value={levels.indexOf(now)} aria-label="Thinking" aria-valuetext={names[now]} oninput={(e) => (effort = levels[+e.currentTarget.value])} />
			<div class="mt-1 flex justify-between text-xs text-muted"><span>{names[levels[0]]}</span><span>{names[levels.at(-1)!]}</span></div>
		{/if}
		<p class="mt-3 text-xs text-muted">More thinking helps with hard questions, but is slower and uses more tokens.{#if effort && !simple}{' '}<button type="button" class="text-accent underline underline-offset-2" onclick={() => (effort = null)}>Use the default</button>{/if}</p>
	</div>
</Dropdown>
