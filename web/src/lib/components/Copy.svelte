<script lang="ts">
	import { Check, Copy } from '@lucide/svelte';
	let { text, label = 'Copy' }: { text: string; label?: string } = $props();
	let state = $state<'idle' | 'done' | 'failed'>('idle');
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

<button type="button" class="btn" onclick={copy}>
	{#if state === 'done'}<Check size={14} />Copied{:else if state === 'failed'}Select and copy it by hand{:else}<Copy size={14} />{label}{/if}
</button>
