<script lang="ts">
	import type { ChatServer } from '#lib/api.ts';
	import Dropdown from '#lib/components/Dropdown.svelte';
	import { Wrench } from '@lucide/svelte';
	let { servers, chosen = $bindable(), onchange }: { servers: ChatServer[]; chosen: string[]; onchange: () => void } = $props();
	const usable = (s: ChatServer) => s.connected && s.tools > 0;
	const on = $derived(servers.filter((s) => usable(s) && chosen.includes(s.name)).length);
	function toggle(name: string, yes: boolean) {
		chosen = yes ? [...chosen, name] : chosen.filter((n) => n !== name);
		onchange();
	}
</script>

<Dropdown label={on ? `Tools: ${on} on` : 'Tools'} up>
	{#snippet button()}<Wrench size={15} class={on ? 'text-accent' : 'text-muted'} /><span class={on ? 'text-accent' : 'text-muted'}>Tools{on ? ` · ${on}` : ''}</span>{/snippet}
	<div class="max-h-[min(24rem,50dvh)] overflow-y-auto p-1.5">
		{#each servers as s (s.name)}
			<label class={['flex items-center gap-3 rounded-lg px-2.5 py-2', usable(s) && 'cursor-pointer hover:bg-tint']}>
				<input type="checkbox" class="size-4" checked={usable(s) && chosen.includes(s.name)} disabled={!usable(s)} onchange={(e) => toggle(s.name, e.currentTarget.checked)} />
				<span class="min-w-0 flex-1 truncate font-medium">{s.name}</span>
				<span class="shrink-0 text-xs text-muted">{#if !s.connected && s.personal}<a class="text-accent underline underline-offset-2" href="/connections">Connect your account</a>{:else if !usable(s)}Not available{:else}{s.tools === 1 ? '1 tool' : `${s.tools} tools`}{/if}</span>
			</label>
		{/each}
	</div>
</Dropdown>
