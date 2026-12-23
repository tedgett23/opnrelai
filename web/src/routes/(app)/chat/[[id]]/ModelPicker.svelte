<script lang="ts">
	import type { ChatModel } from '#lib/api.ts';
	import Dropdown from '#lib/components/Dropdown.svelte';
	import { Check, ChevronDown } from '@lucide/svelte';
	let { models, recent, value, open = $bindable(false), onpick }: { models: ChatModel[]; recent: string[]; value: string; open?: boolean; onpick: (id: string) => void } = $props();

	const SHOWN = 100;
	let search = $state('');
	const chosen = $derived(models.find((m) => m.id === value));
	const found = $derived.by(() => {
		const words = search.toLowerCase().split(/\s+/).filter(Boolean);
		return models.filter((m) => words.every((w) => m.id.toLowerCase().includes(w)));
	});
	const groups = $derived.by(() => {
		const out = new Map<string, ChatModel[]>();
		const last = search ? [] : recent.map((id) => models.find((m) => m.id === id)).filter((m) => !!m);
		if (last.length && models.length > 8) out.set('Recent', last);
		for (const m of found.slice(0, SHOWN)) {
			const title = m.provider ?? 'Routes';
			out.set(title, [...(out.get(title) ?? []), m]);
		}
		return [...out];
	});
	function pick(id: string) {
		open = false;
		search = '';
		onpick(id);
	}
</script>

<Dropdown label="Model: {chosen?.name ?? (value || 'none')}" bind:open>
	{#snippet button()}<span class="truncate">{chosen?.name ?? (value || 'Choose a model')}</span><ChevronDown size={15} class="shrink-0 text-muted" />{/snippet}
	{#if models.length > 8}
		<div class="border-b border-line p-2">
			<!-- svelte-ignore a11y_autofocus -->
			<input class="field py-1.5" placeholder="Search models" aria-label="Search models" autofocus bind:value={search} onkeydown={(e) => e.key === 'Enter' && found[0] && pick(found[0].id)} />
		</div>
	{/if}
	<div class="max-h-[min(24rem,60dvh)] overflow-y-auto p-1.5">
		{#each groups as [title, list] (title)}
			<p class="px-2.5 pt-2 pb-1 text-xs font-medium text-muted">{title}</p>
			{#each list as m (m.id)}
				<button type="button" class="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-page" aria-current={m.id === value ? 'true' : undefined} onclick={() => pick(m.id)}>
					<span class="min-w-0 wrap-anywhere">{m.name}</span>{#if m.id === value}<Check size={15} class="shrink-0 text-accent" />{/if}
				</button>
			{/each}
		{:else}<p class="p-3 text-muted">No models found</p>{/each}
		{#if found.length > SHOWN}<p class="px-2.5 py-2 text-xs text-muted">{found.length - SHOWN} more. Search to find them.</p>{/if}
	</div>
</Dropdown>
