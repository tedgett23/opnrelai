<script lang="ts">
	import type { Snippet } from 'svelte';
	let { title, onclose, wide = false, children }: { title: string; onclose: () => void; wide?: boolean; children: Snippet } = $props();
	const open = (el: HTMLDialogElement) => el.showModal();
</script>

<dialog
	{@attach open}
	{onclose}
	aria-label={title}
	class={['panel m-auto w-[calc(100%-2rem)] p-6 text-ink shadow-xl backdrop:bg-black/50', wide ? 'max-w-3xl' : 'max-w-lg']}
>
	<h2 class="mb-5 text-base font-semibold">{title}</h2>
	{@render children()}
</dialog>
