<script lang="ts">
	import type { Snippet } from 'svelte';
	import favicon from '#lib/assets/favicon.svg';
	let { title, text, children }: { title: string; text: string; children: Snippet } = $props();
</script>

<main class="auth grid min-h-dvh place-items-center p-4">
	<div class="w-full max-w-[26rem]">
		<div class="mb-6 flex justify-center items-center gap-2.5 text-xl tracking-tight font-semibold">
			<img src={favicon} alt="" class="size-9" />OpnRelAI
		</div>
		<div class="panel p-6 sm:p-9">
			<h1 class="text-center">{title}</h1>
			<p class="mt-2 mb-7 text-center text-muted">{text}</p>
			{@render children()}
		</div>
	</div>
</main>
