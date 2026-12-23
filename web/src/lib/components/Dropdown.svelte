<script lang="ts">
	// A button with a panel that closes on a click elsewhere or Escape.
	import { float } from '#lib/float.ts';
	import type { Snippet } from 'svelte';
	let { label, up = false, open = $bindable(false), button, children }: { label: string; up?: boolean; open?: boolean; button: Snippet; children: Snippet } = $props();
	let root: HTMLElement;
</script>

<svelte:window
	onpointerdown={(e) => {
		if (open && !root.contains(e.target as Node)) open = false;
	}}
	onkeydown={(e) => {
		if (e.key !== 'Escape' || !open) return;
		open = false;
		root.querySelector('button')?.focus();
	}}
/>

<div bind:this={root} class="min-w-0">
	<button type="button" class="flex max-w-full items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-medium hover:bg-page" aria-expanded={open} aria-label={label} title={label} onclick={() => (open = !open)}>{@render button()}</button>
	{#if open}<div {@attach float(() => root, up)} class="panel max-h-(--room) w-80 max-w-[calc(100vw-1rem)] overflow-y-auto text-sm text-ink shadow-xl">{@render children()}</div>{/if}
</div>
