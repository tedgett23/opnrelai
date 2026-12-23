<script lang="ts">
	import { Check, Copy, X } from '@lucide/svelte';
	/** `small` is just an icon. */
	let { text, label = 'Copy', small = false }: { text: string; label?: string; small?: boolean } = $props();
	let state = $state<'idle' | 'done' | 'failed'>('idle');
	const said = $derived(state === 'done' ? 'Copied' : state === 'failed' ? 'Select and copy it by hand' : label);
	async function copy() {
		try {
			// Only available over HTTPS or on localhost.
			await navigator.clipboard.writeText(text);
			state = 'done';
		} catch {
			state = 'failed';
		}
		setTimeout(() => (state = 'idle'), 2500);
	}
</script>

<button type="button" class={small ? 'icon-btn' : 'btn'} onclick={copy} title={small ? said : undefined} aria-label={small ? said : undefined}>
	{#if state === 'done'}<Check size={14} />{:else if state === 'idle'}<Copy size={14} />{:else if small}<X size={14} />{/if}{#if !small}{said}{/if}
</button>
