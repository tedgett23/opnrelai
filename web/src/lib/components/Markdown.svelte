<script lang="ts">
	// Markdown as elements and never as HTML, because what a model writes cannot be trusted.
	import { lexer, type Token, type Tokens } from 'marked';
	import Copy from '#lib/components/Copy.svelte';
	import Markdown from '#lib/components/Markdown.svelte';
	let { text = '', tokens }: { text?: string; tokens?: Token[] } = $props();

	const list = $derived((tokens ?? lexer(text, { gfm: true, breaks: true })) as Tokens.Generic[]);
	const web = (href: string) => (/^(https?:|mailto:)/i.test(href) ? href : undefined);
	const HEADINGS = ['mt-5 text-lg', 'mt-5 text-base', 'mt-4 text-[0.95rem]'];
	const decoder = document.createElement('textarea');
	/** Turns `&amp;` into `&`. A textarea never runs what is in it. */
	function plain(s: string) {
		if (!s.includes('&')) return s;
		decoder.innerHTML = s.replaceAll('<', '&lt;');
		return decoder.value;
	}
</script>

{#each list as t, i (i)}
	{#if t.type === 'paragraph'}<p class="my-3 first:mt-0 last:mb-0"><Markdown tokens={t.tokens} /></p>
	{:else if t.type === 'text' || t.type === 'escape'}{#if t.tokens}<Markdown tokens={t.tokens} />{:else}{plain(t.text)}{/if}
	{:else if t.type === 'strong'}<strong class="font-semibold"><Markdown tokens={t.tokens} /></strong>
	{:else if t.type === 'em'}<em><Markdown tokens={t.tokens} /></em>
	{:else if t.type === 'del'}<del><Markdown tokens={t.tokens} /></del>
	{:else if t.type === 'br'}<br />
	{:else if t.type === 'codespan'}<code class="rounded bg-page px-1 py-0.5 font-mono text-[0.85em] wrap-anywhere">{t.text}</code>
	{:else if t.type === 'link'}<a class="text-accent underline underline-offset-2 wrap-anywhere" href={web(t.href)} title={t.href} target="_blank" rel="noopener noreferrer"><Markdown tokens={t.tokens} /></a>
	{:else if t.type === 'image'}<!-- Loading it could tell someone else what was said here. --><a class="text-accent underline underline-offset-2" href={web(t.href)} title={t.href} target="_blank" rel="noopener noreferrer">{t.text || 'Image'}</a>
	{:else if t.type === 'heading'}<svelte:element this={`h${Math.min(t.depth + 1, 6)}`} class={['mb-2 font-semibold first:mt-0', HEADINGS[t.depth - 1] ?? 'mt-4']}><Markdown tokens={t.tokens} /></svelte:element>
	{:else if t.type === 'code'}
		<section class="my-3 overflow-hidden rounded-lg border border-line bg-page first:mt-0 last:mb-0">
			<header class="flex items-center justify-between border-b border-line bg-panel py-0.5 pr-1 pl-3 text-xs text-muted">{t.lang || 'Code'}<Copy text={t.text} small /></header>
			<pre class="overflow-x-auto p-3 font-mono text-xs leading-5">{t.text}</pre>
		</section>
	{:else if t.type === 'list'}
		<svelte:element this={t.ordered ? 'ol' : 'ul'} start={t.ordered ? t.start : undefined} class={['my-3 space-y-1.5 pl-6 first:mt-0 last:mb-0', t.ordered ? 'list-decimal' : 'list-disc']}>
			{#each t.items as item, j (j)}
				<li class={[item.task && '-ml-5 list-none']}>{#if item.task}<input type="checkbox" class="mr-1.5" checked={item.checked} disabled />{/if}<Markdown tokens={item.tokens.filter((x: Token) => x.type !== 'checkbox')} /></li>
			{/each}
		</svelte:element>
	{:else if t.type === 'blockquote'}<blockquote class="my-3 border-l-2 border-line pl-4 text-muted"><Markdown tokens={t.tokens} /></blockquote>
	{:else if t.type === 'table'}
		<div class="my-3 overflow-x-auto rounded-lg border border-line">
			<table class="w-full">
				<thead><tr>{#each t.header as c, j (j)}<th style:text-align={c.align}><Markdown tokens={c.tokens} /></th>{/each}</tr></thead>
				<tbody>{#each t.rows as row, r (r)}<tr>{#each row as c, j (j)}<td class="py-2!" style:text-align={c.align}><Markdown tokens={c.tokens} /></td>{/each}</tr>{/each}</tbody>
			</table>
		</div>
	{:else if t.type === 'hr'}<hr class="my-5 border-line" />
	{:else if t.type === 'html' && /^<br\s*\/?>\s*$/i.test(t.raw)}<br />
	{:else if t.type !== 'space' && t.type !== 'def'}{t.raw}
	{/if}
{/each}
