<script lang="ts">
	// Who may use a provider, route or MCP server: everyone, or one organization.
	import type { OrgRef } from '#lib/api.ts';
	import Select from './Select.svelte';
	let { id, orgs, value, onchange }: { id: string; orgs: OrgRef[]; value: string | null; onchange: (value: string | null) => void } = $props();
</script>

<Select {id} options={[[null, 'Every organization'], ...orgs.map((o) => [o.id, `Only ${o.name}`] as const)]} {value} {onchange} />
