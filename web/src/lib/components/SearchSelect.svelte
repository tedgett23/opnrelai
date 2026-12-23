<script lang="ts" generics="T extends string">
	// A select you can type in. The choice shows as the placeholder while searching.
	import { Check, ChevronDown, Search } from '@lucide/svelte';
	type Option = { value: T; label: string; also?: string; always?: boolean };
	let { id, options, value, onpick }: { id: string; options: Option[]; value: T; onpick: (value: T) => void } = $props();

	let root: HTMLElement;
	let open = $state(false), search = $state(''), at = $state(0);
	const chosen = $derived(options.find((o) => o.value === value)?.label ?? '');
	const found = $derived.by(() => {
		const text = search.trim().toLowerCase();
		return options.filter((o) => o.always || `${o.label} ${o.also ?? ''}`.toLowerCase().includes(text));
	});

	function show() {
		if (open) return;
		open = true;
		search = '';
		at = Math.max(0, options.findIndex((o) => o.value === value));
	}
	function pick(o: Option) {
		open = false;
		onpick(o.value);
	}
	function keydown(e: KeyboardEvent) {
		if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
			if (open) at = (at + (e.key === 'ArrowDown' ? 1 : -1) + found.length) % found.length;
			else show();
		} else if (e.key === 'Enter' && open) pick(found[at]);
		// Otherwise Escape would close the dialog around it too.
		else if (e.key === 'Escape' && open) open = false;
		else return;
		e.preventDefault();
	}
	const inView = (on: boolean) => (el: HTMLElement) => {
		if (on) el.scrollIntoView({ block: 'nearest' });
	};
</script>

<div bind:this={root} class="relative" onfocusout={(e) => { if (!root.contains(e.relatedTarget as Node)) open = false; }}>
	<input
		{id} class={['field cursor-pointer pr-9', open && 'cursor-text']} role="combobox" autocomplete="off" spellcheck="false"
		aria-expanded={open} aria-controls="{id}-list" aria-autocomplete="list" aria-activedescendant={open ? `${id}-${found[at]?.value}` : undefined}
		placeholder={chosen}
		bind:value={() => (open ? search : chosen), (v) => { show(); search = v; at = 0; }}
		onclick={show} onkeydown={keydown}
	/>
	<span class="pointer-events-none absolute inset-y-0 right-3 flex items-center text-muted">{#if open}<Search size={15} />{:else}<ChevronDown size={15} />{/if}</span>
	{#if open}
		<!-- Pressing the mouse must not take the focus away, which would close the list before the click. -->
		<ul id="{id}-list" role="listbox" aria-label="Choices" class="panel absolute inset-x-0 top-full z-20 mt-1 max-h-64 overflow-y-auto p-1.5 shadow-xl" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()}>
			{#each found as o, i (o.value)}
				<!-- svelte-ignore a11y_click_events_have_key_events -->
				<li id="{id}-{o.value}" role="option" aria-selected={o.value === value} {@attach inView(i === at)} class={['flex cursor-pointer items-center justify-between rounded-lg px-2.5 py-1.5', i === at && 'bg-tint', o.value === value && 'font-medium']} onclick={() => pick(o)} onpointermove={() => (at = i)}>
					{o.label}{#if o.value === value}<Check size={15} class="text-accent" />{/if}
				</li>
			{/each}
		</ul>
	{/if}
</div>
