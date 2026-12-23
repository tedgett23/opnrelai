<script lang="ts" module>
	import type { Limit } from '#lib/api.ts';
	/** Cost is typed in dollars and sent in billionths. */
	export type LimitRow = { n: number; metric: Limit['metric']; period: Limit['period']; value: number | null; strict: boolean };
	let next = 0;
	export const toRows = (limits: Limit[]): LimitRow[] =>
		limits.map((l) => ({ n: next++, metric: l.metric, period: l.period, strict: l.strict, value: l.metric === 'cost' ? l.amount / 1e9 : l.amount }));
	export const fromRows = (rows: LimitRow[]) =>
		rows.map((r) => ({ metric: r.metric, period: r.period, strict: r.strict, amount: Math.round((r.value ?? 0) * (r.metric === 'cost' ? 1e9 : 1)) }));
</script>

<script lang="ts">
	import { Plus, X } from '@lucide/svelte';
	let { rows = $bindable() }: { rows: LimitRow[] } = $props();
	const PERIODS = ['minute', 'hour', 'day', 'week', 'month'] as const;
	const METRICS = [['cost', 'US dollars'], ['tokens', 'Tokens'], ['requests', 'Requests'], ['tool_calls', 'Tool calls']] as const;
</script>

<fieldset>
	<legend class="label">Budgets and rate limits</legend>
	<div class="space-y-2">
		{#each rows as r, i (r.n)}
			<div class="flex flex-wrap items-center gap-2">
				<input class="field w-28" type="number" aria-label="Amount" required min={r.metric === 'cost' ? 0.000001 : 1} step={r.metric === 'cost' ? 'any' : 1} bind:value={r.value} />
				<select class="field w-auto" aria-label="Unit" bind:value={r.metric}>{#each METRICS as [v, t] (v)}<option value={v}>{t}</option>{/each}</select>
				<select class="field w-auto" aria-label="Period" bind:value={r.period}>{#each PERIODS as p (p)}<option value={p}>per {p}</option>{/each}</select>
				<label class="flex items-center gap-1.5 text-muted"><input type="checkbox" bind:checked={r.strict} />Strict</label>
				<button type="button" class="icon-btn ml-auto" aria-label="Remove limit" onclick={() => rows.splice(i, 1)}><X size={16} /></button>
			</div>
		{/each}
	</div>
	<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => rows.push({ n: next++, metric: 'cost', period: 'month', value: null, strict: false })}><Plus size={14} />Add limit</button>
	{#if rows.length}
		<p class="hint">Periods follow the UTC calendar. Spending can go slightly over, because requests already running are allowed to finish. Strict limits check the database before every request, which is slower, and refuse requests when it is down.</p>
		{#if rows.some((r) => r.metric === 'cost')}<p class="hint">Models without a known price count as free. Set prices under Providers.</p>{/if}
	{/if}
</fieldset>
