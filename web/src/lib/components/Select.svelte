<script lang="ts" generics="T extends string | null">
	// The one way to choose from a list. Long lists can be searched by typing.
	// With `free` it is a text field, and the options are only suggestions.
	import { float } from '#lib/float.ts';
	import { Check, ChevronDown, Search } from '@lucide/svelte';
	type Option = { value: T; label: string; /** Also found by this. */ also?: string; /** Shown whatever is searched for. */ always?: boolean };
	type Props = {
		options: readonly (Option | readonly [value: T, label: string])[];
		value: T;
		onchange: (value: T) => void;
		id?: string;
		/** Its name, where it has no label element. */
		label?: string;
		placeholder?: string;
		free?: boolean;
		required?: boolean;
		small?: boolean;
		class?: string;
		onkeydown?: (e: KeyboardEvent) => void;
	};
	let { options, value, onchange, id, label, placeholder = '', free = false, required = false, small = false, class: size = '', onkeydown }: Props = $props();

	const SHOWN = 100;
	const uid = $props.id();
	let root: HTMLElement, field = $state<HTMLElement>();
	let open = $state(false), search = $state(''), at = $state(0);
	let typed = '', typedAt = 0;
	const all = $derived(options.map((o): Option => ('value' in o ? o : { value: o[0], label: o[1] })));
	const typing = $derived(free || all.length > 12);
	const chosen = $derived(all.find((o) => o.value === value)?.label ?? '');
	const found = $derived.by(() => {
		const text = (free ? (value ?? '') : search).trim().toLowerCase();
		return typing ? all.filter((o) => o.always || `${o.label} ${o.also ?? ''}`.toLowerCase().includes(text)) : all;
	});
	const shown = $derived(found.slice(0, SHOWN));
	/** There is nothing left to suggest once it is typed in full. */
	const visible = $derived(open && !(free && (!found.length || (found.length === 1 && found[0].value === value))));

	function show() {
		if (open) return;
		open = true;
		search = '';
		at = free ? -1 : Math.max(0, all.findIndex((o) => o.value === value));
	}
	function pick(o?: Option) {
		if (!o) return;
		open = false;
		if (o.value !== value) onchange(o.value);
	}
	/** Jumps to what starts with the letters typed, as there is no field to type them in. */
	function jump(letter: string) {
		if (Date.now() - typedAt > 800) typed = '';
		typedAt = Date.now();
		typed += letter.toLowerCase();
		show();
		const to = all.findIndex((o) => o.label.toLowerCase().startsWith(typed));
		if (to >= 0) at = to;
	}
	function keydown(e: KeyboardEvent) {
		const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
		if (step) {
			if (!visible) show();
			else if (shown.length) at = at < 0 ? (step > 0 ? 0 : shown.length - 1) : (at + step + shown.length) % shown.length;
		} else if (visible && e.key === 'Enter' && (!free || at >= 0)) pick(shown[at]);
		else if (!typing && e.key === ' ') {
			if (visible) pick(shown[at]);
			else show();
		} else if (visible && !typing && (e.key === 'Home' || e.key === 'End')) at = e.key === 'Home' ? 0 : shown.length - 1;
		// Otherwise Escape would close the dialog around it too.
		else if (e.key === 'Escape' && visible) open = false;
		else if (!typing && e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) jump(e.key);
		else {
			// What was typed is taken as it is.
			if (e.key === 'Enter') open = false;
			return onkeydown?.(e);
		}
		e.preventDefault();
	}
	const inView = (on: boolean) => (el: HTMLElement) => {
		if (on) el.scrollIntoView({ block: 'nearest' });
	};
	const combobox = $derived({
		id,
		role: 'combobox' as const,
		'aria-label': label,
		'aria-expanded': visible,
		'aria-haspopup': 'listbox' as const,
		'aria-controls': `${uid}-list`,
		'aria-activedescendant': visible && at >= 0 ? `${uid}-${at}` : undefined
	});
</script>

<div bind:this={root} class={['relative', size]} onfocusout={(e) => { if (!root.contains(e.relatedTarget as Node)) open = false; }}>
	{#if typing}
		<input
			{...combobox} bind:this={field} class={['field', !free && 'cursor-pointer truncate pr-9', open && 'cursor-text', small && 'py-1.5', size && !free && 'field-sizing-content']} autocomplete="off" spellcheck="false" {required}
			aria-autocomplete="list" placeholder={chosen || placeholder}
			bind:value={() => (free ? (value ?? '') : open ? search : chosen), (v) => { show(); at = free ? -1 : 0; if (free) onchange(v as T); else search = v; }}
			onclick={show} onkeydown={keydown}
		/>
	{:else}
		<!-- Safari does not focus a button that is clicked. Firefox clicks it when the space bar is let go. -->
		<button {...combobox} bind:this={field} type="button" class={['field flex items-center pr-9 text-left hover:border-muted', small && 'py-1.5']} onclick={() => { field?.focus(); if (open) open = false; else show(); }} onkeydown={keydown} onkeyup={(e) => e.key === ' ' && e.preventDefault()}>
			<span class={['truncate', !chosen && 'text-muted']}>{chosen || placeholder || '\u00a0'}</span>
		</button>
	{/if}
	{#if !free}<span class="pointer-events-none absolute inset-y-0 right-3 flex items-center text-muted">{#if open && typing}<Search size={15} />{:else}<ChevronDown size={15} />{/if}</span>{/if}
	{#if visible}
		<!-- Pressing the mouse must not take the focus away, which would close the list before the click. -->
		<ul id="{uid}-list" role="listbox" aria-label="Choices" {@attach float(() => root)} class="panel max-h-[min(17rem,var(--room))] max-w-[min(28rem,calc(100vw-1rem))] overflow-y-auto p-1.5 text-left text-sm font-normal text-ink shadow-xl" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()}>
			{#each shown as o, i (o.value)}
				<!-- svelte-ignore a11y_click_events_have_key_events -->
				<li id="{uid}-{i}" role="option" aria-selected={o.value === value} {@attach inView(i === at)} class={['option', i === at && 'bg-tint', o.value === value && 'font-medium']} onclick={() => pick(o)} onpointermove={() => (at = i)}>
					<span class="min-w-0 wrap-anywhere">{o.label}</span>{#if o.value === value}<Check size={15} class="shrink-0 text-accent" />{/if}
				</li>
			{:else}<li class="px-2.5 py-1.5 text-muted">Nothing found</li>{/each}
			{#if found.length > SHOWN}<li class="px-2.5 py-1.5 text-xs text-muted">{found.length - SHOWN} more. Type to find them.</li>{/if}
		</ul>
	{/if}
</div>
