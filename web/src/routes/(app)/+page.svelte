<script lang="ts">
	import { goto } from '$app/navigation';
	import { navigating } from '$app/state';
	import { count, duration, keyLabel, money, RANGES, type Top } from '#lib/api.ts';
	import Columns from '#lib/components/Columns.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import { Activity, ArrowRight, Check, CircleDollarSign, Layers, Timer } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	const base = `${location.origin}/v1`;
	const model = $derived(data.models[0] ?? 'provider/model-name');
	const curl = $derived(`curl ${base}/chat/completions \\
  -H "Authorization: Bearer YOUR_VIRTUAL_KEY" \\
  -H "Content-Type: application/json" \\
  -d '{"model": "${model}", "messages": [{"role": "user", "content": "Hello"}]}'`);
	const steps = $derived([
		// Only install administrators manage providers.
		...(data.providers ? [{ done: data.providers.length > 0, title: 'Add a provider', text: 'OpenAI, Anthropic, OpenRouter, or any endpoint that speaks the OpenAI API.', href: '/providers', action: 'Add provider' }] : []),
		{ done: data.keys.length > 0, title: 'Create a virtual key', text: 'Apps use it instead of your provider key.', href: '/keys', action: 'Create key' }
	]);
	const ready = $derived(steps.every((s) => s.done));

	const stats = $derived(data.stats!);
	const t = $derived(stats.totals);
	const label = (iso: string) =>
		stats.bucket === 'day'
			? new Date(iso).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
			: new Date(iso).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
	const series = $derived(stats.series.map((b) => ({ ...b, label: label(b.ts) })));
	const tiles = $derived([
		[Activity, 'Requests', count(t.requests), t.errors ? `${count(t.errors)} failed (${((100 * t.errors) / t.requests).toFixed(1)}%)` : 'None failed'],
		[CircleDollarSign, 'Cost', money(t.cost_nanos), t.unpriced ? `${count(t.unpriced)} requests have no known price` : 'Estimated cost'],
		[Layers, 'Tokens', count(t.input_tokens + t.output_tokens), `${count(t.input_tokens)} in, ${count(t.output_tokens)} out`],
		[Timer, 'Median latency', t.p50_ms === null ? '–' : duration(t.p50_ms), t.p95_ms === null ? '' : `95% within ${duration(t.p95_ms)}`]
	] as const);
</script>

<header class="mb-6 flex flex-wrap items-center justify-between gap-4">
	<div>
		<h1>Overview</h1>
		<p class="mt-1 text-muted">{data.me.org?.name} · Usage and costs</p>
	</div>
	{#if ready}
		<select class="field w-auto" aria-label="Time range" value={data.range} onchange={(e) => goto(`?range=${e.currentTarget.value}`, { reset: false })}>
			{#each RANGES as [value, text] (value)}<option {value}>{text}</option>{/each}
		</select>
	{/if}
</header>

{#if !ready}
	<section class="panel mb-6 divide-y divide-line">
		{#each steps as s (s.href)}
			<div class="flex flex-wrap items-center gap-4 p-4">
				<span class={['grid size-6 shrink-0 place-items-center rounded-full border', s.done ? 'border-accent bg-accent text-on-accent' : 'border-line']}>
					{#if s.done}<Check size={14} aria-label="Done" />{/if}
				</span>
				<div class="flex-1"><p class="font-medium">{s.title}</p><p class="text-muted">{s.text}</p></div>
				{#if !s.done}<a href={s.href} class="btn">{s.action}<ArrowRight size={14} /></a>{/if}
			</div>
		{/each}
	</section>
{/if}

{#if t.requests}
	<div class={['mb-6 space-y-4 transition-opacity', navigating.to?.url.pathname === '/' && 'opacity-50']}>
		<dl class="grid grid-cols-2 gap-3 sm:gap-4 xl:grid-cols-4">
			{#each tiles as [Icon, name, value, note] (name)}
				<div class="panel min-w-0 p-3 sm:p-5">
					<dt class="flex items-center gap-2 text-xs font-medium text-muted sm:text-sm">
						<Icon size={16} class="shrink-0 text-accent" />{name}
					</dt>
					<dd class="mt-3 text-xl font-semibold tracking-tight wrap-anywhere sm:text-2xl">{value}</dd>
					<dd class="mt-1 text-xs text-muted">{note}</dd>
				</div>
			{/each}
		</dl>
		<div class="grid gap-4 lg:grid-cols-2">
			<Columns title="Requests" points={series.map((b) => ({ label: b.label, value: b.requests }))} format={count} />
			<Columns title="Cost" color="var(--mint)" points={series.map((b) => ({ label: b.label, value: b.cost_nanos }))} format={money} />
		</div>
		<div class="grid gap-4 lg:grid-cols-2">
			{@render top('Models by cost', stats.models)}
			{@render top('Keys by cost', stats.keys.map((k) => ({ ...k, name: keyLabel(k, stats.keys) })))}
			{#if stats.teams.length}{@render top('Teams by cost', stats.teams)}{/if}
			{#if stats.people.length}{@render top('People by cost, personal keys', stats.people)}{/if}
		</div>
	</div>
{:else if ready && !stats.tools.length}
	<div class="panel mb-6 p-10 text-center"><p class="font-medium">No requests in this period</p><p class="mt-1 text-muted">Send one with the command below, or choose a longer period.</p></div>
{/if}

{#if stats.tools.length}
	<section class="panel mb-6 overflow-x-auto">
		<h2 class="px-4 py-4 text-base font-semibold">MCP tools by calls</h2>
		<table class="w-full">
			<thead><tr><th>Tool</th><th class="text-right">Calls</th><th class="text-right">Failed</th><th class="text-right">Typical duration</th></tr></thead>
			<tbody class="tabular-nums">
				{#each stats.tools as r (r.name)}<tr><td class="break-all">{r.name}</td><td class="text-right">{count(r.calls)}</td><td class="text-right">{count(r.errors)}</td><td class="text-right whitespace-nowrap">{duration(r.p50_ms)}</td></tr>{/each}
			</tbody>
		</table>
	</section>
{/if}

{#snippet top(title: string, rows: (Top & { id?: string })[])}
	<section class="panel overflow-x-auto">
		<h2 class="px-4 py-4 text-base font-semibold">{title}</h2>
		<table class="w-full">
			<thead><tr><th>Name</th><th class="text-right">Requests</th><th class="text-right">Tokens</th><th class="text-right">Cost</th></tr></thead>
			<tbody class="tabular-nums">
				{#each rows as r (r.id ?? r.name)}<tr><td class="break-all">{r.name}</td><td class="text-right">{count(r.requests)}</td><td class="text-right">{count(r.tokens)}</td><td class="text-right">{money(r.cost_nanos)}</td></tr>{/each}
			</tbody>
		</table>
	</section>
{/snippet}

{#if !t.requests}
	<section class="panel p-4">
		<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
			<div><h2 class="font-semibold">Send a request</h2><p class="text-muted">Or point an OpenAI SDK at <code>{base}</code>, or an Anthropic one at <code>{location.origin}</code>.</p></div>
			<Copy text={curl} label="Copy command" />
		</div>
		<pre class="overflow-x-auto rounded-md bg-page p-4 font-mono text-xs leading-relaxed">{curl}</pre>
	</section>
{/if}
