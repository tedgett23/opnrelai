<script lang="ts">
	// Which models and MCP tools a policy or key allows.
	import { api, message, type Choices } from '#lib/api.ts';
	import AllowEdit from '#lib/components/AllowEdit.svelte';
	type Props = {
		models: string[] | null;
		tools: string[] | null;
		above: string;
		/** Whose key it is for, so only what they may use is offered. */
		of?: { team_id: string | null; user_id: string | null };
	};
	let { models = $bindable(), tools = $bindable(), above, of }: Props = $props();
	const from = $derived(of ? `/models?key=true${of.team_id ? `&team=${of.team_id}` : ''}${of.user_id ? `&user=${of.user_id}` : ''}` : '/models');
	let choices = $state<Choices>(), error = $state('');
	$effect(() => {
		const asked = from;
		api<Choices>(asked).then((c) => { if (asked === from) choices = c; }, (e) => (error = message(e)));
	});
</script>

{#if choices}
	<AllowEdit kind="models" bind:list={models} {above} {choices} />
	<AllowEdit kind="tools" bind:list={tools} {above} {choices} />
{:else}<p class="text-muted" role={error ? 'alert' : undefined}>{error || 'Loading…'}</p>{/if}
