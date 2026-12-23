<script lang="ts">
	import { amount, type Limit } from '#lib/api.ts';
	let { limits }: { limits: Limit[] } = $props();
	const part = (l: Limit) => Math.min(1, l.used / l.amount);
</script>

{#if limits.length}
	<ul class="min-w-44 space-y-1.5 text-xs">
		{#each limits as l (l.metric + l.period)}
			<li>
				<span class={['tabular-nums', l.used >= l.amount ? 'text-danger' : 'text-muted']}>{amount(l.metric, l.used)} of {amount(l.metric, l.amount)} per {l.period}</span>
				<span class="mt-1 block h-1 overflow-hidden rounded-full bg-line" aria-hidden="true"><span class={['block h-full rounded-full', l.used >= l.amount ? 'bg-danger' : 'bg-accent']} style:width="{100 * part(l)}%"></span></span>
			</li>
		{/each}
	</ul>
{:else}<span class="text-muted">None</span>{/if}
