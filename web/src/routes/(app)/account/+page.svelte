<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, signInWith } from '#lib/api.ts';
	import { takeNotice } from '#lib/notice.ts';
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
	let notice = $state(takeNotice());
	async function run(action: () => Promise<unknown>) {
		notice = '';
		try {
			await action();
		} catch (err) {
			notice = message(err);
		}
		await invalidateAll();
	}
</script>

<h1 class="mb-6">Account</h1>
{#if notice}<p class="warning mb-4 max-w-md" role="status">{notice}</p>{/if}
{#if data.account.sso.length}
	<section class="panel mb-6 max-w-md p-6">
		<h2 class="font-semibold">Single sign-on</h2>
		<ul class="mt-2 divide-y divide-line">
			{#each data.account.sso as s (s.id)}
				<li class="flex items-center gap-3 py-2.5">
					<span class="min-w-0 flex-1 truncate">{s.name}<span class="block text-xs text-muted">{s.linked ? 'You can sign in with this' : 'Not connected'}</span></span>
					{#if !s.linked}<button class="btn" onclick={() => run(() => signInWith(s.id, 'link'))}>Connect</button>
					{:else if data.account.has_password}<button class="btn" onclick={() => run(() => api(`/sso/${s.id}/link`, 'DELETE'))}>Disconnect</button>{/if}
				</li>
			{/each}
		</ul>
	</section>
{/if}
{#if data.account.has_password}<section class="panel max-w-md p-6">
	<h2 class="mb-4 font-semibold">Change password</h2>
	<form onsubmit={submit} class="space-y-4">
		<input class="hidden" type="email" autocomplete="username" value={data.status.user?.email} readonly />
		<div><label class="label" for="current">Current password</label><input id="current" class="field" type="password" autocomplete="current-password" required bind:value={current} /></div>
		<div><label class="label" for="next">New password</label><input id="next" class="field" type="password" autocomplete="new-password" minlength="10" required aria-describedby="next-hint" bind:value={next} /><p class="hint" id="next-hint">At least 10 characters. Your other devices will be signed out.</p></div>
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		{#if done}<p class="text-accent" role="status">Password changed.</p>{/if}
		<button class="btn btn-primary" disabled={busy}>Change password</button>
	</form>
</section>{:else}<p class="text-muted">You have no password. An install administrator can give you a link to choose one.</p>{/if}
