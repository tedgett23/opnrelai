<script lang="ts">
	import { page } from '$app/state';
</script>

<main class="grid min-h-dvh place-items-center p-4 text-center">
	<div>
		<h1 class="text-lg font-semibold">{page.status === 404 ? 'Not found' : page.status === 403 ? 'You cannot open this page' : 'This page could not load'}</h1>
		<p class="mt-1 mb-4 text-muted">{page.status === 404 ? 'Check the address, or go back to the overview.' : page.status === 403 ? page.error?.message : 'The server may be down or still starting.'}</p>
		<a href="/" class="btn" data-sveltekit-reload>Go to overview</a>
	</div>
</main>
