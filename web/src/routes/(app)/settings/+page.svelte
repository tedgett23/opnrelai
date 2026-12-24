<script lang="ts">
	import { invalidateAll } from '$app/navigation';
	import { api, message, type Settings } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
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
			warning: 'Everything people send to models, and everything models answer, will be stored in your database. That can include personal data, passwords and trade secrets. Administrators can read all of it, and each person their own. Team admins cannot read their team’s.'
		},
		{
			key: 'log_headers',
			title: 'Save request headers',
			text: 'Useful for tracing. Headers that look like credentials are masked.',
			warning: 'Header values can identify people and systems. Masking goes by header name, so a secret in a header with an unusual name would be stored as it is.'
		}
	];

	let confirming = $state<(typeof SWITCHES)[number] | null>(null), hiding = $state(false), shortening = $state(false);
	const several = $derived((data.status.orgs?.length ?? 0) > 1);
	let days = $derived(data.settings.log_retention_days);
	let error = $state(''), done = $state(false);

	async function save(change: Partial<Settings>) {
		error = '';
		done = false;
		confirming = null;
		hiding = false;
		shortening = false;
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
	function toggleKeys(e: Event & { currentTarget: HTMLInputElement }) {
		if (e.currentTarget.checked) return save({ show_keys: true });
		e.currentTarget.checked = true;
		hiding = true;
	}
</script>

<h1 class={several ? 'mb-1' : 'mb-6'}>Settings</h1>
{#if several}<p class="mb-6 text-muted">These are only for {data.me.org?.name}. Each organization has its own.</p>{/if}
<section class="panel max-w-2xl divide-y divide-line">
	<h2 class="p-4 font-semibold">Request logs</h2>
	{#each SWITCHES as s (s.key)}
		<label class="flex cursor-pointer items-start gap-3 p-4">
			<input class="mt-0.5" type="checkbox" checked={data.settings[s.key]} onchange={(e) => toggle(s, e)} />
			<span><span class="block font-medium">{s.title}</span><span class="text-muted">{s.text}</span></span>
		</label>
	{/each}
	<form class="flex flex-wrap items-end gap-3 p-4" onsubmit={(e) => { e.preventDefault(); if (days < data.settings.log_retention_days) shortening = true; else save({ log_retention_days: days }); }}>
		<div><label class="label" for="days">Days to keep logs</label><input id="days" class="field w-32" type="number" min="1" max="3650" required bind:value={days} /></div>
		<button class="btn" disabled={days === data.settings.log_retention_days}>Save</button>
		<p class="hint w-full">Older logs are deleted within an hour of passing this age. This also limits how far back costs are shown.</p>
	</form>
</section>
<section class="panel mt-6 max-w-2xl divide-y divide-line">
	<h2 class="p-4 font-semibold">Virtual keys</h2>
	<label class="flex cursor-pointer items-start gap-3 p-4">
		<input class="mt-0.5" type="checkbox" checked={data.settings.show_keys} onchange={toggleKeys} />
		<span><span class="block font-medium">Allow viewing keys after they are created</span><span class="text-muted">Whoever manages a shared key can view it. Personal keys can only be viewed by their owner. Each view is in the audit log.</span></span>
	</label>
</section>
{#if error}<p class="mt-4 text-danger" role="alert">{error}</p>{:else if done}<p class="mt-4 text-accent" role="status">Settings saved.</p>{/if}

{#if shortening}<Confirm title="Delete older logs?" text="Logs of this organization that are more than {days} {days === 1 ? 'day' : 'days'} old are deleted within an hour, along with their costs. This cannot be undone." action="Delete and save" onclose={() => (shortening = false)} onconfirm={() => save({ log_retention_days: days })} />{/if}
{#if hiding}
	<Modal title="Stop showing keys?" onclose={() => (hiding = false)}>
		<p class="warning flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" />The stored copies of this organization’s keys are deleted. Existing keys keep working, but can never be viewed again, even if you turn this back on.</p>
		<p class="mt-3">New keys are shown once, when they are created.</p>
		<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={() => (hiding = false)}>Cancel</button><button class="btn btn-primary" onclick={() => save({ show_keys: false })}>Delete copies and turn off</button></div>
	</Modal>
{/if}
{#if confirming}
	<Modal title="{confirming.title}?" onclose={() => (confirming = null)}>
		<p class="warning flex gap-2"><TriangleAlert size={16} class="mt-0.5 shrink-0" />{confirming.warning}</p>
		<p class="mt-3">This applies to new requests. Turning it off later does not delete what was already saved.</p>
		<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={() => (confirming = null)}>Cancel</button><button class="btn btn-primary" onclick={() => confirming && save({ [confirming.key]: true })}>I understand, turn it on</button></div>
	</Modal>
{/if}
