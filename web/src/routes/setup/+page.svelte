<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message } from '#lib/api.ts';
	import AuthCard from '#lib/components/AuthCard.svelte';
	let name = $state(''), email = $state(''), password = $state('');
	let error = $state(''), busy = $state(false);
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api('/setup', 'POST', { name, email, password });
			await invalidateAll();
		} catch (err) {
			error = message(err);
		}
		busy = false;
	}
</script>

<AuthCard title="Create the admin account" text="This account manages providers and keys for the whole install.">
	<form onsubmit={submit} class="space-y-4">
		<div><label class="label" for="name">Name</label><input id="name" class="field" autocomplete="name" bind:value={name} /></div>
		<div><label class="label" for="email">Email</label><input id="email" class="field" type="email" autocomplete="username" required bind:value={email} /></div>
		<div>
			<label class="label" for="password">Password</label>
			<input id="password" class="field" type="password" autocomplete="new-password" minlength="10" required aria-describedby="pw-hint" bind:value={password} />
			<p class="hint" id="pw-hint">At least 10 characters.</p>
		</div>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<button class="btn btn-primary w-full" disabled={busy}>Create account</button>
	</form>
</AuthCard>
