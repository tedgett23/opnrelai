<script lang="ts">
	// Which models or MCP tools are allowed: everything, or some of what each provider or server has.
	import type { Choices } from '#lib/api.ts';
	import PickMany from '#lib/components/PickMany.svelte';
	import Select from '#lib/components/Select.svelte';
	import { X } from '@lucide/svelte';
	let { list = $bindable(), kind, above, choices }: { list: string[] | null; kind: 'models' | 'tools'; above: string; choices: Choices } = $props();
	const TEXT = {
		models: { title: 'Models', add: 'Add a provider or route…', from: 'provider or route', none: 'so every request is refused' },
		tools: { title: 'MCP tools', add: 'Add an MCP server…', from: 'MCP server', none: 'so no tools are offered' }
	};
	const text = $derived(TEXT[kind]);
	const uid = $props.id();

	/** Routes are allowed by name, and everything else as `provider/model` or `server/tool`. */
	const isRoute = (entry: string) => kind === 'models' && (!entry.includes('/') || choices.routes.includes(entry));
	const source = (entry: string) => (isRoute(entry) ? entry : entry.slice(0, entry.indexOf('/')));
	const has = (name: string, entry: string) => !isRoute(entry) && source(entry) === name;
	/** What there is a row for, also when nothing of it is chosen yet. A route has a row of its own. */
	type Row = { name: string; route: boolean };
	const rowsOf = (entries: string[]) => entries.map((e): Row => ({ name: source(e), route: isRoute(e) })).filter((r, i, all) => all.findIndex((o) => o.name === r.name && o.route === r.route) === i);
	// The form edits its own copy; it is recreated each time it opens.
	// svelte-ignore state_referenced_locally
	let rows = $state(rowsOf(list ?? []));
	const chosen = (name: string) => (list ?? []).filter((e) => has(name, e)).map((e) => e.slice(name.length + 1));
	const options = (name: string) => choices[kind].filter((e) => e.startsWith(`${name}/`)).map((e) => ({ value: e.slice(name.length + 1), about: choices.about[e] }));
	const left = $derived([
		...(kind === 'models' ? choices.providers : choices.servers).filter((n) => !rows.some((r) => !r.route && r.name === n)).map((n) => ({ value: `+${n}`, label: n })),
		...(kind === 'models' ? choices.routes : []).filter((n) => !rows.some((r) => r.route && r.name === n)).map((n) => ({ value: `=${n}`, label: `${n} (route)` }))
	]);

	function add(v: string) {
		const row = { name: v.slice(1), route: v[0] === '=' };
		rows.push(row);
		list = [...(list ?? []), row.route ? row.name : `${row.name}/*`];
	}
	function pick(name: string, values: string[]) {
		list = [...(list ?? []).filter((e) => !has(name, e)), ...values.map((v) => `${name}/${v}`)];
	}
	function remove(row: Row, i: number) {
		rows.splice(i, 1);
		list = (list ?? []).filter((e) => (row.route ? e !== row.name : !has(row.name, e)));
	}
	function all() {
		list = null;
		rows = [];
	}
</script>

<fieldset>
	<legend class="label">{text.title}</legend>
	<label class="flex items-center gap-2"><input type="radio" name="allow-{uid}" checked={list === null} onchange={all} />{above}</label>
	<label class="mt-1.5 flex items-center gap-2"><input type="radio" name="allow-{uid}" checked={list !== null} onchange={() => (list = [])} />Only these</label>
	{#if list}
		<div class="mt-2 rounded-lg border border-line">
			{#each rows as r, i (`${r.route}${r.name}`)}
				<div class="flex items-center gap-2 border-b border-line py-2 pr-1.5 pl-3">
					<span class="w-2/5 min-w-0 wrap-anywhere sm:w-1/3">{r.name === '*' ? 'Any' : r.name}</span>
					<div class="min-w-0 flex-1">
						{#if r.route}<span class="text-muted">Route</span>
						{:else}<PickMany label="{text.title} of {r.name}" many={kind} options={options(r.name)} value={chosen(r.name)} onchange={(v) => pick(r.name, v)} />{/if}
					</div>
					<button type="button" class="icon-btn" aria-label="Remove {r.name}" title="Remove" onclick={() => remove(r, i)}><X size={16} /></button>
				</div>
			{/each}
			<div class="p-2">
				{#if left.length}<Select label="Add a {text.from}" placeholder={text.add} options={left} value="" onchange={add} />
				{:else}<p class="px-1 text-xs text-muted">{rows.length ? 'Everything there is has been added.' : `There is no ${text.from} to add yet.`}</p>{/if}
			</div>
		</div>
		{#if !list.length}<p class="mt-1.5 text-xs text-warn">Nothing is allowed yet, {text.none}.</p>{/if}
	{/if}
</fieldset>
