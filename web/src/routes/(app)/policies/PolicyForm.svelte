<script lang="ts">
	import { api, message, type Policy, type Team } from '#lib/api.ts';
	import AccessEdit from '#lib/components/AccessEdit.svelte';
	import Modal from '#lib/components/Modal.svelte';
	let { policy, teams, onclose, onsaved }: { policy: Policy | null; teams: Team[]; onclose: () => void; onsaved: () => void } = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	let name = $state(policy?.name ?? ''), models = $state(policy?.models ? [...policy.models] : null), tools = $state(policy?.tools ? [...policy.tools] : null);
	// svelte-ignore state_referenced_locally
	let chosen = $state(policy?.teams.map((t) => t.id) ?? []);
	let error = $state(''), busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api(policy ? `/policies/${policy.id}` : '/policies', policy ? 'PUT' : 'POST', { name, models, tools, ...(!policy?.is_default && { teams: chosen }) });
			onsaved();
		} catch (err) {
			error = message(err);
			busy = false;
		}
	}
</script>

<Modal title={policy ? `Edit ${policy.name}` : 'Add access policy'} {onclose} wide>
	<form onsubmit={submit} class="space-y-5">
		<div><label class="label" for="p-name">Name</label><input id="p-name" class="field" required maxlength="100" bind:value={name} /></div>
		{#if policy?.is_default}
			<p class="text-muted">This is for teams without another policy, people without a team, and keys that belong to the organization.</p>
		{:else if teams.length}
			<fieldset>
				<legend class="label">Teams</legend>
				<div class="max-h-48 space-y-2 overflow-y-auto rounded-lg border border-line p-3">
					{#each teams as t (t.id)}
						<label class="flex items-center gap-2">
							<input type="checkbox" value={t.id} bind:group={chosen} /><span class="min-w-0 wrap-anywhere">{t.name}</span>
							{#if t.policy && t.policy_id !== policy?.id}<span class="text-xs text-muted">{chosen.includes(t.id) ? 'leaves' : 'has'} the policy {t.policy}</span>{/if}
						</label>
					{/each}
				</div>
			</fieldset>
		{:else}<p class="text-muted">There are no teams yet. Once there are, you can give them this policy here or on the Teams page.</p>{/if}
		<AccessEdit bind:models bind:tools above="Everything the organization has" />
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={onclose}>Cancel</button><button class="btn btn-primary" disabled={busy}>{policy ? 'Save changes' : 'Add policy'}</button></div>
	</form>
</Modal>
