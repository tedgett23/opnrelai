<script lang="ts">
	// Which models or MCP tools are allowed.
	import { api } from '#lib/api.ts';
	import { X } from '@lucide/svelte';
	let { list = $bindable(), kind, above }: { list: string[] | null; kind: 'models' | 'tools'; above: string } = $props();
	const TEXT = {
		models: { title: 'Models', one: 'Model to allow', example: 'openai/* or a route name', form: 'provider/model', none: 'every request would be refused' },
		tools: { title: 'MCP tools', one: 'Tool to allow', example: 'github/* or github/get_*', form: 'server/tool', none: 'no tools are offered' }
	};
	const text = $derived(TEXT[kind]);
	let typed = $state('');
	let known = $state<string[]>([]);
	// Only for suggestions, so a failure just means typing the name.
	api<{ routes: string[]; models: string[]; tools: string[] }>('/models').then((r) => {
		const all = [...new Set(r[kind].map((m) => `${m.split('/')[0]}/*`))];
		known = [...(kind === 'models' ? r.routes : []), ...all, ...r[kind]];
	}, () => {});
	const uid = $props.id();

	function add() {
		const m = typed.trim();
		if (m && !list?.includes(m)) list = [...(list ?? []), m];
		typed = '';
	}
</script>

<fieldset>
	<legend class="label">{text.title}</legend>
	<label class="flex items-center gap-2"><input type="radio" name="allow-{uid}" checked={list === null} onchange={() => (list = null)} />{above}</label>
	<label class="mt-1.5 flex items-center gap-2"><input type="radio" name="allow-{uid}" checked={list !== null} onchange={() => (list = [])} />Only these</label>
	{#if list}
		<div class="mt-2 flex gap-2">
			<input class="field" aria-label={text.one} placeholder={text.example} list="known-{uid}" autocomplete="off" bind:value={typed} onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); add(); } }} />
			<datalist id="known-{uid}">{#each known as m (m)}<option value={m}></option>{/each}</datalist>
			<button type="button" class="btn" onclick={add}>Allow</button>
		</div>
		<ul class="mt-2 flex flex-wrap gap-1.5">
			{#each list as m (m)}
				<li class="flex items-center gap-1 rounded-md bg-page py-0.5 pr-0.5 pl-2 font-mono text-xs break-all">{m}<button type="button" class="icon-btn p-1" aria-label="Remove {m}" onclick={() => (list = list!.filter((x) => x !== m))}><X size={12} /></button></li>
			{:else}<li class="text-xs text-warn">Nothing is allowed yet, so {text.none}.</li>{/each}
		</ul>
		<p class="hint">Write them as <code>{text.form}</code>. <code>*</code> stands for anything.</p>
	{/if}
</fieldset>
