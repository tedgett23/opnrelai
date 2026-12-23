<script lang="ts">
	import type { ChatFile } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { FileText, X } from '@lucide/svelte';
	let { files, onremove }: { files: ChatFile[]; onremove?: (at: number) => void } = $props();
	let viewing = $state.raw<ChatFile | null>(null);
</script>

{#each files as f, i (i)}
	<div class="relative">
		{#if f.kind === 'image'}
			<button type="button" class="block overflow-hidden rounded-xl border border-line" aria-label="View {f.name}" title={f.name} onclick={() => (viewing = f)}><img src={f.data} alt={f.name} class={onremove ? 'size-14 object-cover' : 'max-h-64 max-w-full'} /></button>
		{:else}
			<button type="button" class={['flex max-w-60 items-center gap-2 rounded-xl border border-line bg-panel px-3 text-sm disabled:cursor-default', onremove ? 'h-14' : 'py-2.5']} title={f.name} disabled={f.kind === 'pdf'} onclick={() => (viewing = f)}><FileText size={18} class="shrink-0 text-accent" /><span class="truncate">{f.name}</span></button>
		{/if}
		{#if onremove}<button type="button" class="absolute -top-1.5 -right-1.5 rounded-full border border-line bg-panel p-0.5 text-muted hover:text-ink" aria-label="Remove {f.name}" title="Remove" onclick={() => onremove(i)}><X size={13} /></button>{/if}
	</div>
{/each}

{#if viewing}
	<Modal title={viewing.name} wide onclose={() => (viewing = null)}>
		{#if viewing.kind === 'image'}<img src={viewing.data} alt={viewing.name} class="mx-auto max-h-[70dvh]" />
		{:else}<pre class="max-h-[70dvh] overflow-auto font-mono text-xs wrap-anywhere whitespace-pre-wrap">{viewing.data}</pre>{/if}
	</Modal>
{/if}
