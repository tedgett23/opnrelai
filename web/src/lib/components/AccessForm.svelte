<script lang="ts">
	// Edits what an org, team, person or key may use, and its name where it has one.
	import { api, message, type Access } from '#lib/api.ts';
	import LimitsEdit, { fromRows, toRows } from '#lib/components/LimitsEdit.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import AllowEdit from '#lib/components/AllowEdit.svelte';
	let { title, path, access, name, above, canLimit = true, onclose, onsaved }: {
		title: string;
		path: string;
		access: Access;
		name?: string;
		above: string;
		canLimit?: boolean;
		onclose: () => void;
		onsaved: () => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	let newName = $state(name ?? '');
	// svelte-ignore state_referenced_locally
	let models = $state(access.models ? [...access.models] : null);
	// svelte-ignore state_referenced_locally
	let tools = $state(access.tools ? [...access.tools] : null);
	// svelte-ignore state_referenced_locally
	let rows = $state(toRows(access.limits));
	let error = $state(''), busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api(path, 'PATCH', { ...(name !== undefined && newName !== name && { name: newName }), ...(canLimit && { models, tools, limits: fromRows(rows) }) });
			onsaved();
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<Modal {title} {onclose} wide>
	<form onsubmit={submit} class="space-y-5">
		{#if name !== undefined}<div><label class="label" for="a-name">Name</label><input id="a-name" class="field" required maxlength="100" bind:value={newName} /></div>{/if}
		{#if canLimit}
			<AllowEdit kind="models" bind:list={models} {above} />
			<AllowEdit kind="tools" bind:list={tools} {above} />
			<LimitsEdit bind:rows />
		{/if}
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={onclose}>Cancel</button><button class="btn btn-primary" disabled={busy}>Save changes</button></div>
	</form>
</Modal>
