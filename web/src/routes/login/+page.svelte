<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message } from '#lib/api.ts';
	import AuthCard from '#lib/components/AuthCard.svelte';
	let email = $state(''), password = $state('');
	let error = $state(''), busy = $state(false);
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api('/login', 'POST', { email, password });
			await invalidateAll();
		} catch (err) {
			error = message(err);
		}
		busy = false;
	}
</script>

<AuthCard title="Sign in" text="Use your OpnRelAI account.">
	<form onsubmit={submit} class="space-y-4">
		<div><label class="label" for="email">Email</label><input id="email" class="field" type="email" autocomplete="username" required bind:value={email} /></div>
		<div><label class="label" for="password">Password</label><input id="password" class="field" type="password" autocomplete="current-password" required bind:value={password} /></div>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<button class="btn btn-primary w-full" disabled={busy}>Sign in</button>
	</form>
</AuthCard>
