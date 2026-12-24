<script lang="ts">
	// Chooses several things from a list, or all of them. What is typed can be a pattern with `*`.
	import { float } from '#lib/float.ts';
	import { Check, ChevronDown, Search } from '@lucide/svelte';
	type Props = {
		label: string;
		/** What they are called, such as `models`. */
		many: string;
		options: { value: string; about?: string }[];
		/** Names and patterns. `*` alone is all of them. */
		value: string[];
		onchange: (value: string[]) => void;
	};
	let { label, many, options, value, onchange }: Props = $props();

	const SHOWN = 100;
	const uid = $props.id();
	let root: HTMLElement, button: HTMLButtonElement;
	let open = $state(false), search = $state(''), at = $state(0);
	const all = $derived(value.includes('*'));
	const typed = $derived(search.trim());
	const rows = $derived.by(() => {
		const known = [...value.filter((v) => v !== '*' && !options.some((o) => o.value === v)).map((v) => ({ value: v, about: v.includes('*') ? 'Everything that matches this' : 'Not in the list right now' })), ...options];
		const found = known.filter((o) => o.value.toLowerCase().includes(typed.toLowerCase()));
		// Anything can be allowed by name, also before the provider lists it.
		const own = typed && typed !== '*' && !known.some((o) => o.value === typed) ? [{ value: typed, about: typed.includes('*') ? 'Allow everything that matches this' : 'Allow this name' }] : [];
		return [...(typed && typed !== '*' ? [] : [{ value: '*', about: 'Also those added later' }]), ...found.slice(0, SHOWN), ...own];
	});
	const hidden = $derived(options.length - SHOWN);
	const text = $derived(all ? `All ${many}` : value.join(', ') || `Choose ${many}`);

	function show() {
		open = true;
		search = '';
		at = 0;
	}
	function close(focus = false) {
		open = false;
		if (focus) button.focus();
	}
	function toggle(v?: string) {
		if (v === undefined) return;
		if (v === '*') onchange(all ? [] : ['*']);
		else onchange(value.includes(v) ? value.filter((x) => x !== v) : [...value.filter((x) => x !== '*'), v]);
		if (v === typed) search = '';
	}
	function keydown(e: KeyboardEvent) {
		if (e.key === 'ArrowDown' || e.key === 'ArrowUp') at = (at + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % Math.max(1, rows.length);
		else if (e.key === 'Enter') toggle(rows[at]?.value);
		// Otherwise Escape would close the dialog around it too.
		else if (e.key === 'Escape') close(true);
		else return;
		e.preventDefault();
	}
	const inView = (on: boolean) => (el: HTMLElement) => {
		if (on) el.scrollIntoView({ block: 'nearest' });
	};
	const focus = (el: HTMLElement) => el.focus();
</script>

<div bind:this={root} class="relative min-w-0" onfocusout={(e) => { if (!root.contains(e.relatedTarget as Node)) close(); }}>
	<button bind:this={button} type="button" class="field flex items-center pr-9 text-left hover:border-muted" aria-label="{label}: {text}" aria-haspopup="listbox" aria-expanded={open} title={all ? undefined : value.join('\n')} onclick={() => { button.focus(); if (open) close(); else show(); }}>
		<span class={['truncate', !value.length && 'text-warn']}>{text}</span>
		{#if !all && value.length > 1}<span class="ml-1.5 shrink-0 text-xs text-muted">({value.length})</span>{/if}
	</button>
	<span class="pointer-events-none absolute inset-y-0 right-3 flex items-center text-muted"><ChevronDown size={15} /></span>
	{#if open}
		<!-- Pressing the mouse must not take the focus away, which would close the list before the click. -->
		<div {@attach float(() => root)} class="panel max-w-[min(28rem,calc(100vw-1rem))] flex-col overflow-hidden text-left text-sm font-normal text-ink shadow-xl open:flex" style:max-height="min(20rem, var(--room))">
			<div class="relative border-b border-line">
				<Search size={15} class="pointer-events-none absolute inset-y-0 left-3 my-auto text-muted" />
				<input
					{@attach focus} class="w-full bg-transparent py-2.5 pr-3 pl-9 outline-none placeholder:text-muted" autocomplete="off" spellcheck="false" placeholder="Search, or type a name with *"
					role="combobox" aria-label="Search {many}" aria-expanded="true" aria-controls="{uid}-list" aria-autocomplete="list" aria-activedescendant={rows.length ? `${uid}-${at}` : undefined}
					bind:value={() => search, (v) => { search = v; at = 0; }} onkeydown={keydown}
				/>
			</div>
			<ul id="{uid}-list" role="listbox" aria-multiselectable="true" aria-label={label} class="min-h-0 flex-1 overflow-y-auto p-1.5" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()}>
				{#each rows as o, i (o.value)}
					<!-- svelte-ignore a11y_click_events_have_key_events -->
					<li id="{uid}-{i}" role="option" aria-selected={value.includes(o.value)} {@attach inView(i === at)} class={['option justify-start', i === at && 'bg-tint']} onclick={() => toggle(o.value)} onpointermove={() => (at = i)}>
						<span class={['grid size-4 shrink-0 place-items-center rounded border', value.includes(o.value) ? 'border-accent bg-accent text-on-accent' : 'border-muted']}>{#if value.includes(o.value)}<Check size={12} strokeWidth={3} />{/if}</span>
						<span class="min-w-0"><span class="wrap-anywhere">{o.value === '*' ? `All ${many}` : o.value}</span>{#if o.about}<span class="line-clamp-2 text-xs text-muted">{o.about}</span>{/if}</span>
					</li>
				{/each}
				{#if !typed && hidden > 0}<li class="px-2.5 py-1.5 text-xs text-muted">{hidden} more. Type to find them.</li>{/if}
			</ul>
		</div>
	{/if}
</div>
