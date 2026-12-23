<script lang="ts">
	// One measure over time. The hover readout is also reachable by keyboard and as a table.
	type Point = { label: string; value: number };
	let { title, points, format, color = 'var(--accent)' }: { title: string; points: Point[]; format: (n: number) => string; color?: string } = $props();

	let width = $state(400);
	let active = $state<number | null>(null);
	const H = 168, TOP = 8, LEFT = 52, BOTTOM = 22;

	/** The smallest 1, 2 or 5 times a power of ten that covers the data in two steps. */
	const top = $derived.by(() => {
		const max = Math.max(...points.map((p) => p.value));
		if (max <= 0) return 0;
		const unit = 10 ** Math.floor(Math.log10(max / 2));
		return 2 * unit * [1, 2, 5, 10].find((m) => 2 * m * unit >= max * 0.999)!;
	});
	// The width is zero for a moment while the page is being put together.
	const band = $derived(Math.max(0, width - LEFT) / points.length);
	const bar = $derived(Math.max(1, Math.min(24, band * 0.72)));
	const y = (v: number) => TOP + (H - TOP - BOTTOM) * (1 - (top ? v / top : 0));
	const every = $derived(Math.ceil(points.length / Math.max(2, Math.floor((width - LEFT) / 80))));

	function shape(i: number, v: number) {
		const x = LEFT + band * i + (band - bar) / 2, h = y(0) - y(v), r = Math.min(4, bar / 2, h);
		return `M${x} ${y(0)}V${y(v) + r}q0 ${-r} ${r} ${-r}h${bar - 2 * r}q${r} 0 ${r} ${r}V${y(0)}z`;
	}
	function key(e: KeyboardEvent) {
		const step = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
		if (!step) return;
		e.preventDefault();
		active = Math.max(0, Math.min(points.length - 1, (active ?? (step > 0 ? -1 : points.length)) + step));
	}
	const shown = $derived(active === null ? null : points[active]);
</script>

<section class="panel min-w-0 p-4">
	<h2 class="text-base font-semibold">{title}</h2>
	<div class="relative mt-3" bind:clientWidth={width}>
		<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
		<svg {width} height={H} role="img" aria-label="{title}. Use the arrow keys to read each value." tabindex="0" class="block max-w-full" onkeydown={key} onblur={() => (active = null)} onpointerleave={() => (active = null)}>
			{#each top ? [0, top / 2, top] : [0] as t (t)}
				<line x1={LEFT} x2={width} y1={y(t)} y2={y(t)} stroke="var(--line)" stroke-dasharray="4 4" />
				<text x={LEFT - 8} y={y(t) + 4} text-anchor="end" class="fill-muted text-[11px] tabular-nums">{format(t)}</text>
			{/each}
			{#each points as p, i (i)}
				{#if p.value > 0}<path d={shape(i, p.value)} fill={color} opacity={active === null || active === i ? 1 : 0.45} />{/if}
				{#if i % every === 0}<text x={LEFT + band * (i + 0.5)} y={H - 6} text-anchor="middle" class="fill-muted text-[11px]">{p.label}</text>{/if}
				<rect x={LEFT + band * i} y="0" width={band} height={H - BOTTOM} fill="transparent" role="presentation" onpointerenter={() => (active = i)} />
			{/each}
		</svg>
		{#if shown && active !== null}
			<div class="panel pointer-events-none absolute top-0 px-2.5 py-1.5 whitespace-nowrap shadow-md" style:left="{Math.min(Math.max(LEFT + band * (active + 0.5), 60), width - 60)}px" style:transform="translateX(-50%)" aria-live="polite">
				<strong class="tabular-nums">{format(shown.value)}</strong> <span class="text-muted">{shown.label}</span>
			</div>
		{/if}
	</div>
	<details class="mt-2 text-xs text-muted">
		<summary class="cursor-pointer">Show as table</summary>
		<div class="mt-2 max-h-48 overflow-y-auto">
			<table class="w-full tabular-nums"><tbody>
				{#each points as p, i (i)}<tr><td class="px-0 py-1">{p.label}</td><td class="px-0 py-1 text-right text-ink">{format(p.value)}</td></tr>{/each}
			</tbody></table>
		</div>
	</details>
</section>
