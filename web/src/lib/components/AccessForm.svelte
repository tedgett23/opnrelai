<script lang="ts">
	// Edits the name and limits of an org, team, person or key, and what a key or team may use.
	import { api, message, type Limit, type Policy } from '#lib/api.ts';
	import AccessEdit from '#lib/components/AccessEdit.svelte';
	import LimitsEdit, { fromRows, toRows } from '#lib/components/LimitsEdit.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import PaidBy from '#lib/components/PaidBy.svelte';
	import Select from '#lib/components/Select.svelte';
	let { title, path, limits, name, key, team, payers = [], canLimit = true, onclose, onsaved }: {
		title: string;
		path: string;
		limits: Limit[];
		name?: string;
		key?: { models: string[] | null; tools: string[] | null; team_id: string | null; user_id: string | null };
		team?: { policy_id: string | null; policies: Policy[] };
		/** The teams that could pay for their own key. */
		payers?: { id: string; name: string }[];
		canLimit?: boolean;
		onclose: () => void;
		onsaved: () => void;
	} = $props();

	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	let newName = $state(name ?? ''), models = $state(key?.models ? [...key.models] : null), tools = $state(key?.tools ? [...key.tools] : null);
	// svelte-ignore state_referenced_locally
	let payer = $state(key?.team_id ?? null), policy = $state(team?.policy_id ?? null), rows = $state(toRows(limits));
	let error = $state(''), busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		try {
			await api(path, 'PATCH', {
				...(name !== undefined && newName !== name && { name: newName }),
				...(key && payer !== key.team_id && { team_id: payer }),
				...(canLimit && { limits: fromRows(rows), ...(key && { models, tools }), ...(team && policy !== team.policy_id && { policy_id: policy }) })
			});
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
		{#if payers.length > 1}<PaidBy teams={payers} value={payer} onchange={(t) => (payer = t)} />{/if}
		{#if canLimit}
			{#if team}
				<div>
					<label class="label" for="a-policy">Access policy</label>
					<Select id="a-policy" options={team.policies.map((p) => [p.is_default ? null : p.id, p.name] as const)} value={policy} onchange={(v) => (policy = v)} />
					<p class="hint">Decides which models and MCP tools the team may use.</p>
				</div>
			{/if}
			{#if key}<AccessEdit bind:models bind:tools above="Everything its owner may use" of={{ team_id: payer, user_id: key.user_id }} />{/if}
			<LimitsEdit bind:rows team={!!team} />
		{/if}
		{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
		<div class="flex justify-end gap-2"><button type="button" class="btn" onclick={onclose}>Cancel</button><button class="btn btn-primary" disabled={busy}>Save changes</button></div>
	</form>
</Modal>
