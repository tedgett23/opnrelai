<script lang="ts">
	import { goto } from '$app/navigation';
	import { api, message } from '#lib/api.ts';
	import AuthCard from '#lib/components/AuthCard.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
	let password = $state(''), error = $state(''), busy = $state(false);
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api(data.path, 'POST', { password });
			await goto('/', { refreshAll: true });
		} catch (err) {
			error = message(err);
		}
		busy = false;
	}
</script>

{#if data.problem}
	<AuthCard title="This link does not work" text={data.problem}><a class="btn w-full" href="/login">Go to sign in</a></AuthCard>
{:else}
	<AuthCard title="Choose a password" text="For {data.email}.">
		<form onsubmit={submit} class="space-y-4">
			<input class="hidden" type="email" autocomplete="username" value={data.email} readonly />
			<div><label class="label" for="password">Password</label><input id="password" class="field" type="password" autocomplete="new-password" minlength="10" required aria-describedby="pw-hint" bind:value={password} /><p class="hint" id="pw-hint">At least 10 characters.</p></div>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			<button class="btn btn-primary w-full" disabled={busy}>Save and sign in</button>
		</form>
	</AuthCard>
{/if}
