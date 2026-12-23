<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, signInWith } from '#lib/api.ts';
	import AuthCard from '#lib/components/AuthCard.svelte';
	import { takeNotice } from '#lib/notice.ts';
	import { LogIn } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();
	let email = $state(''), password = $state('');
	let error = $state(takeNotice()), busy = $state(false);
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
	async function leave(id: string) {
		busy = true;
		error = '';
		try {
			await signInWith(id, 'sign_in');
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<AuthCard title="Sign in" text="Use your OpnRelAI account.">
	{#if data.status.sso?.length}
		{#if error}<p class="mb-4 text-danger" role="alert">{error}</p>{/if}
		<div class="space-y-2">
			{#each data.status.sso as s (s.id)}<button class="btn btn-primary w-full" disabled={busy} onclick={() => leave(s.id)}><LogIn size={16} />Sign in with {s.name}</button>{/each}
		</div>
		<p class="my-5 flex items-center gap-3 text-xs text-muted before:h-px before:flex-1 before:bg-line after:h-px after:flex-1 after:bg-line">or with a password</p>
	{/if}
	<form onsubmit={submit} class="space-y-4">
		<div><label class="label" for="email">Email</label><input id="email" class="field" type="email" autocomplete="username" required bind:value={email} /></div>
		<div><label class="label" for="password">Password</label><input id="password" class="field" type="password" autocomplete="current-password" required bind:value={password} /></div>
		{#if error && !data.status.sso?.length}<p class="text-danger" role="alert">{error}</p>{/if}
		<button class={['btn w-full', !data.status.sso?.length && 'btn-primary']} disabled={busy}>Sign in</button>
	</form>
</AuthCard>
