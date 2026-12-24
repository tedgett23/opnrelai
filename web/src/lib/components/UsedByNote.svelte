<script lang="ts">
	// Under the name of something: who may use it, unless that is everyone, and who looks after it.
	import type { Place, UsedBy } from '#lib/api.ts';
	let { places: orgs, value, owner, canEdit }: { places: Place[]; value: UsedBy; owner: string | null; canEdit: boolean } = $props();
	const ownerName = $derived(orgs.length > 1 ? orgs.find((o) => o.id === owner)?.name : undefined);
	// The only organization is everyone there is.
	const everyone = $derived(value.everyone || (orgs.length === 1 && value.orgs.length > 0));
	const names = $derived(orgs.filter((o) => value.orgs.includes(o.id)).map((o) => o.name));
</script>

{#if !everyone}<span class="block text-xs font-normal {names.length ? 'text-muted' : 'text-warn'}">{names.length ? `Only ${names.join(', ')}` : 'Nobody can use it'}</span>{/if}
{#if !canEdit}<span class="block text-xs font-normal text-muted">Managed by a global admin</span>{:else if ownerName}<span class="block text-xs font-normal text-muted">Added by {ownerName}</span>{/if}
