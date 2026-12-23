<script lang="ts">
	import { api, message } from '#lib/api.ts';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
	let current = $state(''), next = $state('');
	let error = $state(''), done = $state(false), busy = $state(false);
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		done = false;
		try {
			await api('/password', 'POST', { current, new: next });
			current = next = '';
			done = true;
		} catch (err) {
			error = message(err);
		}
		busy = false;
	}
</script>

<h1 class="mb-6 text-xl font-semibold">Account</h1>
<section class="panel max-w-md p-6">
	<h2 class="mb-4 font-semibold">Change password</h2>
	<form onsubmit={submit} class="space-y-4">
		<input class="hidden" type="email" autocomplete="username" value={data.status.user?.email} readonly />
		<div><label class="label" for="current">Current password</label><input id="current" class="field" type="password" autocomplete="current-password" required bind:value={current} /></div>
		<div><label class="label" for="next">New password</label><input id="next" class="field" type="password" autocomplete="new-password" minlength="10" required aria-describedby="next-hint" bind:value={next} /><p class="hint" id="next-hint">At least 10 characters. Your other devices will be signed out.</p></div>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		{#if done}<p class="text-accent" role="status">Password changed.</p>{/if}
		<button class="btn btn-primary" disabled={busy}>Change password</button>
	</form>
</section>
