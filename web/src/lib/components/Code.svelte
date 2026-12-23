<script lang="ts">
	// Text as it was sent or returned. JSON is laid out and coloured.
	import { lines, plain } from '#lib/json.ts';
	import Copy from '#lib/components/Copy.svelte';
	let { text, title = '', failed = false }: { text: string; title?: string; failed?: boolean } = $props();
	const json = $derived(lines(text));
	const COLORS = { key: 'text-sky', string: 'text-warn', number: 'text-mint', word: 'text-accent', mark: 'text-muted' };
</script>

<section class={['overflow-hidden rounded-lg border bg-page', failed ? 'border-danger/40' : 'border-line']}>
	{#if title}
		<header class="flex items-center justify-between gap-2 border-b border-line bg-panel py-1 pr-1.5 pl-3">
			<h3 class={['text-xs font-semibold', failed && 'text-danger']}>{title}</h3>
			<Copy text={json ? plain(json) : text} small />
		</header>
	{/if}
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div class="max-h-[36rem] overflow-auto p-3 font-mono text-xs leading-5" tabindex="0" role="group" aria-label={title || 'Content'}>
		{#if json}
			{#each json as l, i (i)}
				<div class="flex"><span class="guides shrink-0" style:width="{l.depth * 2}ch"></span><span class="min-w-0 wrap-anywhere whitespace-pre-wrap">{#each l.tokens as t, j (j)}<span class={COLORS[t.kind]}>{t.text}</span>{/each}</span></div>
			{/each}
		{:else}
			<pre class="font-mono wrap-anywhere whitespace-pre-wrap">{text}</pre>
		{/if}
	</div>
</section>
