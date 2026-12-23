<script lang="ts">
	import type { Snippet } from 'svelte';
	import favicon from '#lib/assets/favicon.svg';
	let { title, text, children }: { title: string; text: string; children: Snippet } = $props();
</script>

<main class="grid min-h-dvh place-items-center p-4">
	<div class="w-full max-w-sm">
		<div class="mb-6 flex items-center gap-2.5 text-base font-semibold">
			<img src={favicon} alt="" class="size-7" />OpnRelAI
		</div>
		<div class="panel p-6">
			<h1 class="text-lg font-semibold">{title}</h1>
			<p class="mt-1 mb-5 text-muted">{text}</p>
			{@render children()}
		</div>
	</div>
</main>
