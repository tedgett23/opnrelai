<script lang="ts">
	// One tool the model used, or wants to use.
	import type { ChatMessage, ToolCall } from '#lib/api.ts';
	import Code from '#lib/components/Code.svelte';
	import { Check, ChevronRight, LoaderCircle, ShieldQuestionMark, TriangleAlert } from '@lucide/svelte';
	let { call, result, busy, onanswer }: { call: ToolCall; result?: ChatMessage; busy: boolean; onanswer?: (yes: boolean, always: boolean) => void } = $props();

	const waiting = $derived(!result && !busy && !!onanswer);
	/** A script is easier to read by itself than inside JSON. */
	const input = $derived.by(() => {
		try {
			const v = JSON.parse(call.arguments || '{}');
			return Object.keys(v).length === 1 && typeof v.code === 'string' ? v.code : call.arguments;
		} catch {
			return call.arguments;
		}
	});
	const empty = $derived(!input || /^\s*\{\s*\}\s*$/.test(input));
</script>

<div class={['my-2 rounded-lg border', waiting ? 'border-warn/40 bg-warn-soft' : 'border-line']}>
	<details class="group/call" open={waiting}>
		<summary class="flex cursor-pointer list-none items-center gap-2 px-3 py-2 text-muted [&::-webkit-details-marker]:hidden">
			{#if result?.failed}<TriangleAlert size={14} class="shrink-0 text-warn" />{:else if result}<Check size={14} class="shrink-0 text-mint" />{:else if waiting}<ShieldQuestionMark size={14} class="shrink-0 text-warn" />{:else if busy}<LoaderCircle size={14} class="shrink-0 animate-spin" />{/if}
			<span class="min-w-0 flex-1 truncate"><span class="font-medium text-ink">{call.title ?? call.name}</span>{#if call.server}{' '}· {call.server}{/if}</span>
			<ChevronRight size={14} class="shrink-0 transition-transform group-open/call:rotate-90" />
		</summary>
		<div class="space-y-2 px-3 pb-3">
			{#if !empty}<Code text={input} title="Input" />{/if}
			{#if result}<Code text={result.content} title="Result" failed={result.failed} />{:else if empty}<p class="text-muted">No input</p>{/if}
		</div>
	</details>
	{#if waiting}
		<div class="flex flex-wrap items-center gap-2 border-t border-warn/30 px-3 py-2.5">
			<p class="mr-auto">Let the model run this?</p>
			<button class="btn py-1.5" onclick={() => onanswer!(false, false)}>Don't allow</button>
			<button class="btn py-1.5" onclick={() => onanswer!(true, true)}>Always in this chat</button>
			<button class="btn btn-primary py-1.5" onclick={() => onanswer!(true, false)}>Allow</button>
		</div>
	{/if}
</div>
