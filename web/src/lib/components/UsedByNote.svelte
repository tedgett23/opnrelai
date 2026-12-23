<script lang="ts">
	// Under the name of something: who may use it, unless that is everyone, and who looks after it.
	import type { Place, UsedBy } from '#lib/api.ts';
	let { places: orgs, value, owner, canEdit }: { places: Place[]; value: UsedBy; owner: string | null; canEdit: boolean } = $props();
	const ownerName = $derived(orgs.length > 1 ? orgs.find((o) => o.id === owner)?.name : undefined);
	// All of the only organization is everyone there is.
	const everyone = $derived(value.everyone || (orgs.length === 1 && value.places.some((p) => p.org_id === orgs[0].id && !p.team_id)));
	const names = $derived(
		orgs.flatMap((o) => {
			const here = value.places.filter((p) => p.org_id === o.id);
			if (!here.length) return [];
			const teams = o.teams.filter((t) => here.some((p) => p.team_id === t.id)).map((t) => t.name).join(', ');
			if (!teams) return [o.name];
			return [orgs.length > 1 ? `${o.name} (${teams})` : teams];
		})
	);
</script>

{#if !everyone}<span class="block text-xs font-normal {names.length ? 'text-muted' : 'text-warn'}">{names.length ? `Only ${names.join(', ')}` : 'Nobody can use it'}</span>{/if}
{#if !canEdit}<span class="block text-xs font-normal text-muted">Managed by a global admin</span>{:else if ownerName}<span class="block text-xs font-normal text-muted">Added by {ownerName}</span>{/if}
