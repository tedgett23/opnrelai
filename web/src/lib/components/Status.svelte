<script lang="ts">
	import type { Log } from '#lib/api.ts';
	import { CircleAlert, CircleCheck } from '@lucide/svelte';
	let { log }: { log: Log } = $props();
	const failed = $derived(log.status >= 400 || log.error !== null);
	const text = $derived(!failed ? 'OK' : log.status === 499 || (log.status < 400 && log.error === 'The client disconnected') ? 'Cancelled' : log.status < 400 ? (log.api.startsWith('tools/') ? 'Failed' : 'Broke off') : String(log.status));
</script>

<span class={['inline-flex items-center gap-1.5 whitespace-nowrap', failed ? 'text-danger' : 'text-muted']}>
	{#if failed}<CircleAlert size={14} />{:else}<CircleCheck size={14} />{/if}{text}
</span>
