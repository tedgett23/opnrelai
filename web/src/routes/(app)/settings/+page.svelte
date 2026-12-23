<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Settings } from '#lib/api.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { TriangleAlert } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	type Switch = 'log_content' | 'log_headers';
	const SWITCHES: { key: Switch; title: string; text: string; warning: string }[] = [
		{
			key: 'log_content',
			title: 'Save prompts and responses',
			text: 'Lets you read whole conversations in the logs.',
			warning: 'Everything people send to models, and everything models answer, will be stored in your database. That can include personal data, passwords and trade secrets. Administrators can read all of it, team admins their team’s, and each person their own.'
		},
		{
			key: 'log_headers',
			title: 'Save request headers',
			text: 'Useful for tracing. Headers that look like credentials are masked.',
			warning: 'Header values can identify people and systems. Masking goes by header name, so a secret in a header with an unusual name would be stored as it is.'
		}
	];

	let confirming = $state<(typeof SWITCHES)[number] | null>(null);
	let days = $derived(data.settings.log_retention_days);
	let error = $state(''), done = $state(false);

	async function save(change: Partial<Settings>) {
		error = '';
		done = false;
		confirming = null;
		try {
			await api('/settings', 'PATCH', change);
			done = true;
		} catch (e) {
			error = message(e);
		}
		await invalidateAll();
	}
	function toggle(s: (typeof SWITCHES)[number], e: Event & { currentTarget: HTMLInputElement }) {
		if (!e.currentTarget.checked) return save({ [s.key]: false });
		// Stays off until the warning is accepted.
		e.currentTarget.checked = false;
		confirming = s;
	}
</script>

<h1 class="mb-6 text-xl font-semibold">Settings{#if (data.status.orgs?.length ?? 0) > 1}<span class="ml-2 font-normal text-muted">{data.me.org?.name}</span>{/if}</h1>
<section class="panel max-w-2xl divide-y divide-line">
	<h2 class="p-4 font-semibold">Request logs</h2>
	{#each SWITCHES as s (s.key)}
		<label class="flex cursor-pointer items-start gap-3 p-4">
			<input class="mt-0.5" type="checkbox" checked={data.settings[s.key]} onchange={(e) => toggle(s, e)} />
			<span><span class="block font-medium">{s.title}</span><span class="text-muted">{s.text}</span></span>
		</label>
	{/each}
	{#if data.me.isAdmin}<form class="flex flex-wrap items-end gap-3 p-4" onsubmit={(e) => { e.preventDefault(); save({ log_retention_days: days }); }}>
		<div><label class="label" for="days">Days to keep logs</label><input id="days" class="field w-32" type="number" min="1" max="3650" required bind:value={days} /></div>
		<button class="btn" disabled={days === data.settings.log_retention_days}>Save</button>
		<p class="hint w-full">Older logs are deleted within an hour of passing this age. This also limits how far back costs are shown, and applies to every organization.</p>
	</form>{/if}
</section>
{#if error}<p class="mt-4 text-danger" role="alert">{error}</p>{:else if done}<p class="mt-4 text-accent" role="status">Settings saved.</p>{/if}

{#if confirming}
	<Modal title="{confirming.title}?" onclose={() => (confirming = null)}>
		<p class="warning flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" />{confirming.warning}</p>
		<p class="mt-3">This applies to new requests. Turning it off later does not delete what was already saved.</p>
		<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={() => (confirming = null)}>Cancel</button><button class="btn btn-primary" onclick={() => confirming && save({ [confirming.key]: true })}>I understand, turn it on</button></div>
	</Modal>
{/if}
