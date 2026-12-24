<script lang="ts" module>
	import type { Limit } from '#lib/api.ts';
	/** Cost is typed in dollars and sent in billionths. */
	export type LimitRow = { n: number; metric: Limit['metric']; period: Limit['period']; value: number | null; strict: boolean; per_person: boolean };
	let next = 0;
	export const toRows = (limits: Limit[]): LimitRow[] =>
		limits.map((l) => ({ n: next++, metric: l.metric, period: l.period, strict: l.strict, per_person: l.per_person, value: l.metric === 'cost' ? l.amount / 1e9 : l.amount }));
	export const fromRows = (rows: LimitRow[]) =>
		rows.map((r) => ({ metric: r.metric, period: r.period, strict: r.strict, per_person: r.per_person, amount: Math.round((r.value ?? 0) * (r.metric === 'cost' ? 1e9 : 1)) }));
</script>

<script lang="ts">
	import Select from '#lib/components/Select.svelte';
	import { Plus, X } from '@lucide/svelte';
	let { rows = $bindable(), team = false }: { rows: LimitRow[]; /** Only a team can share a limit, or have one for each person. */ team?: boolean } = $props();
	const PERIODS = (['minute', 'hour', 'day', 'week', 'month'] as const).map((p) => [p, `per ${p}`] as const);
	const METRICS = [['cost', 'US dollars'], ['tokens', 'Tokens'], ['requests', 'Requests'], ['tool_calls', 'Tool calls']] as const;
</script>

<fieldset>
	<legend class="label">Budgets and rate limits</legend>
	<div class="space-y-2">
		{#each rows as r, i (r.n)}
			<div class="flex flex-wrap items-center gap-2">
				<input class="field min-w-20 flex-1" type="number" aria-label="Amount" required min={r.metric === 'cost' ? 0.000001 : 1} step={r.metric === 'cost' ? 'any' : 1} bind:value={r.value} />
				<Select label="Unit" options={METRICS} value={r.metric} onchange={(v) => (r.metric = v)} />
				<Select label="Period" options={PERIODS} value={r.period} onchange={(v) => (r.period = v)} />
				{#if team}<Select label="Who it is for" options={[['shared', 'for the team'], ['each', 'for each person']]} value={r.per_person ? 'each' : 'shared'} onchange={(v) => (r.per_person = v === 'each')} />{/if}
				<label class="flex items-center gap-1.5 text-muted"><input type="checkbox" bind:checked={r.strict} />Strict</label>
				<button type="button" class="icon-btn ml-auto" aria-label="Remove limit" onclick={() => rows.splice(i, 1)}><X size={16} /></button>
			</div>
		{/each}
	</div>
	<button type="button" class="mt-2 inline-flex items-center gap-1 text-accent" onclick={() => rows.push({ n: next++, metric: 'cost', period: 'month', value: null, strict: false, per_person: false })}><Plus size={14} />Add limit</button>
	{#if rows.length}
		<p class="hint">Periods follow the UTC calendar. Spending can go slightly over, because requests already running are allowed to finish. Strict limits check the database before every request, which is slower, and refuse requests when it is down.</p>
		{#if rows.some((r) => r.per_person)}<p class="hint">Each person gets the amount to themselves, for the personal keys and chats that this team pays for. Keys that belong to the team itself do not count towards it.</p>{/if}
		{#if rows.some((r) => r.metric === 'cost')}<p class="hint">Models without a known price count as free. Set prices under Providers.</p>{/if}
	{/if}
</fieldset>
