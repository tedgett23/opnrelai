<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import { api, count, duration, keyLabel, message, money, RANGES, shortTime, type Log } from '#lib/api.ts';
	import LogPanel from '#lib/components/LogPanel.svelte';
	import Status from '#lib/components/Status.svelte';
	import { CodeXml, RefreshCw, Search, Wrench } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	type Batch = { logs: Log[]; more: boolean };
	// Grows with older pages and live updates. Starts over whenever the filters change or the list refreshes.
	const list = $derived.by(() => {
		let rows = $state<Batch>({ ...data.page });
		return rows;
	});
	const logs = $derived(list.logs);
	const previews = $derived(logs.some((l) => l.preview));
	let busy = $state(false), error = $state('');

	const unique = (list: (string | null)[][]) => [...new Map(list.filter(([id]) => id) as [string, string][])];
	const teams = $derived(unique(data.keys.map((k) => [k.team_id, k.team])));
	const owners = $derived(unique(data.keys.map((k) => [k.user_id, k.owner])));

	const params = $derived(page.url.searchParams);
	const filtered = $derived(['q', 'key', 'team', 'user', 'status', 'kind'].some((k) => params.get(k)));

	// Filters live in the address, so going back from a log restores them.
	function filter(name: string, value: string) {
		const next = new URLSearchParams(params.toString());
		if (value) next.set(name, value);
		else next.delete(name);
		next.delete('log');
		goto(`/logs?${next}`, { reset: false, replace: true });
	}
	let typing: ReturnType<typeof setTimeout>;
	function search(value: string) {
		clearTimeout(typing);
		typing = setTimeout(() => filter('q', value), 250);
	}
	// So does the open log, which makes it a link that can be shared. Shallow, so the list is not loaded again.
	const opened = $derived((page.shallow?.url ?? page.url).searchParams.get('log'));
	const place = $derived(logs.findIndex((l) => l.id === opened));
	function href(id: string | null) {
		const next = new URLSearchParams(params.toString());
		if (id) next.set('log', id);
		else next.delete('log');
		return `/logs?${next}`;
	}
	const show = (id: string | null, replace = true) => goto(href(id), { shallow: true, replace });
	// Closing undoes the step that opened it, so Back does not open it again.
	let fromList = false;
	/** Opens a log from a link. Clicks that ask for a new tab are left to the browser. */
	function follow(e: MouseEvent, id: string) {
		if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
		e.preventDefault();
		fromList = !opened;
		show(id, false);
	}
	function close() {
		if (!opened) return;
		if (fromList) history.back();
		else show(null);
	}
	async function more() {
		busy = true;
		error = '';
		const into = list, last = logs[logs.length - 1].id;
		try {
			const next = new URLSearchParams(params.toString());
			next.set('before', last);
			const res = await api<Batch>(`/logs?${next}`);
			// A live update may have replaced the list meanwhile.
			if (into.logs.at(-1)?.id === last) {
				into.logs = [...into.logs, ...res.logs];
				into.more = res.more;
			}
		} catch (e) {
			error = message(e);
		}
		busy = false;
	}

	const EVERY = 2000, KEEP = 1000;
	let live = $state(localStorage.getItem('live-logs') === 'on'), lost = $state(false);
	function toggle() {
		live = !live;
		lost = false;
		if (live) localStorage.setItem('live-logs', 'on');
		else localStorage.removeItem('live-logs');
	}
	/** Adds what the newest page has that the list does not. */
	function merge(into: Batch, fresh: Batch) {
		const known = new Set(into.logs.map((l) => l.id));
		const added = fresh.logs.filter((l) => !known.has(l.id));
		if (!added.length) return;
		// A full page of unknown requests means some in between were missed, so start over from it.
		if (added.length === fresh.logs.length && fresh.more) return void Object.assign(into, fresh);
		// Sorted, because a slow request finishes after ones that started later. Ids start with the time.
		const all = [...added, ...into.logs].sort((a, b) => (a.id < b.id ? 1 : -1));
		into.logs = all.slice(0, KEEP);
		into.more ||= all.length > KEEP;
	}
	$effect(() => {
		if (!live) return;
		const into = list, query = params.toString();
		let timer: ReturnType<typeof setTimeout>, stopped = false, asking = false;
		async function poll() {
			// Hidden tabs wait, and catch up when they are shown again.
			if (stopped || asking || document.hidden) return;
			clearTimeout(timer);
			asking = true;
			try {
				const fresh = await api<Batch>(`/logs?${query}`);
				if (stopped) return;
				merge(into, fresh);
				lost = false;
			} catch {
				if (!stopped) lost = true;
			} finally {
				asking = false;
				if (!stopped) timer = setTimeout(poll, EVERY);
			}
		}
		timer = setTimeout(poll, EVERY);
		document.addEventListener('visibilitychange', poll);
		return () => {
			stopped = true;
			clearTimeout(timer);
			document.removeEventListener('visibilitychange', poll);
		};
	});
</script>

<header class="mb-6 flex items-center justify-between gap-4">
	<h1>Logs</h1>
	<div class="flex items-center gap-2">
		<span class="text-sm text-danger" role="status">{live && lost ? 'Updates stopped. Trying again.' : ''}</span>
		<button class={['btn', live && 'border-accent text-accent']} aria-pressed={live} title={live ? 'Stop adding new requests' : 'Add new requests as they finish'} onclick={toggle}>
			<span class={['size-2 rounded-full', !live ? 'bg-muted' : lost ? 'bg-danger' : 'bg-accent motion-safe:animate-pulse']}></span>Live
		</button>
		<button class="btn" onclick={() => invalidateAll()}><RefreshCw size={14} />Refresh</button>
	</div>
</header>

<div class="mb-4 flex flex-wrap gap-2">
	<select class="field w-auto" aria-label="Time range" value={params.get('range') ?? '24h'} onchange={(e) => filter('range', e.currentTarget.value)}>
		{#each RANGES as [value, text] (value)}<option {value}>{text}</option>{/each}
	</select>
	<label class="relative min-w-48 flex-1">
		<span class="sr-only">Search models, providers and tools</span>
		<Search size={14} class="absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
		<input class="field pl-8" type="search" placeholder="Model, provider or tool" value={params.get('q') ?? ''} oninput={(e) => search(e.currentTarget.value)} />
	</label>
	<select class="field w-auto" aria-label="Virtual key" value={params.get('key') ?? ''} onchange={(e) => filter('key', e.currentTarget.value)}>
		<option value="">All keys</option>
		{#each data.keys as k (k.id)}<option value={k.id}>{keyLabel(k, data.keys)}</option>{/each}
	</select>
	{#each [['team', 'All teams', teams], ['user', 'Everyone', owners]] as const as [name, all, list] (name)}
		{#if list.length}
			<select class="field w-auto" aria-label={name === 'team' ? 'Team' : 'Person'} value={params.get(name) ?? ''} onchange={(e) => filter(name, e.currentTarget.value)}>
				<option value="">{all}</option>
				{#each list as [id, text] (id)}<option value={id}>{text}</option>{/each}
			</select>
		{/if}
	{/each}
	<select class="field w-auto" aria-label="Kind" value={params.get('kind') ?? ''} onchange={(e) => filter('kind', e.currentTarget.value)}>
		<option value="">Models and tools</option><option value="model">Model requests</option><option value="tool">Tool calls</option>
	</select>
	<select class="field w-auto" aria-label="Result" value={params.get('status') ?? ''} onchange={(e) => filter('status', e.currentTarget.value)}>
		<option value="">All results</option><option value="ok">Succeeded</option><option value="error">Failed</option>
	</select>
</div>

{#if !data.settings.log_content}
	<p class="mb-4 text-muted">Prompts and responses are not being saved. {#if data.me.can('settings')}<a class="text-accent underline underline-offset-2" href="/settings">Change this in settings</a> to see conversations for new requests.{/if}</p>
{/if}

{#if logs.length}
	<div class={['panel overflow-x-auto transition-opacity', navigating.to?.url.pathname === '/logs' && 'opacity-50']}>
		<table class="w-full [&_td]:px-3 [&_th]:px-3 [&_th]:whitespace-nowrap">
			<thead><tr><th>Time</th><th>Model or tool</th>{#if previews}<th>Message</th>{/if}<th>Key</th><th>Result</th><th class="text-right">Tokens in / out</th><th class="text-right">Cost</th><th class="text-right">Duration</th></tr></thead>
			<tbody class="tabular-nums [&_td]:py-2">
				{#each logs as l (l.id)}
					<tr class={['relative hover:bg-page', l.id === opened && 'bg-tint']}>
						<td class="whitespace-nowrap"><a href={href(l.id)} onclick={(e) => follow(e, l.id)} data-sveltekit-preload-data="false" class="after:absolute after:inset-0">{shortTime(l.ts)}</a></td>
						<td class="min-w-52 wrap-anywhere">{#if l.api === 'tools/code'}<CodeXml size={14} class="mr-1.5 inline text-muted" aria-label="Script" />{:else if l.api === 'tools/call'}<Wrench size={14} class="mr-1.5 inline text-muted" aria-label="Tool call" />{/if}{l.requested_model}{#if l.provider && l.requested_model !== `${l.provider}/${l.model}`}<span class="block text-xs text-muted">{l.provider}/{l.model}</span>{/if}{#if l.parent_id}<span class="block text-xs text-muted">From a script</span>{/if}</td>
						{#if previews}<td><div class="w-44 truncate text-muted 2xl:w-[28rem]">{l.preview ?? ''}</div></td>{/if}
						<td><div class="max-w-36 truncate">{l.key_name}</div></td>
						<td><Status log={l} /></td>
						<td class="text-right whitespace-nowrap">{l.input_tokens === null ? '–' : `${count(l.input_tokens)} / ${count(l.output_tokens ?? 0)}`}</td>
						<td class="text-right">{l.cost_nanos === null ? '–' : money(l.cost_nanos)}</td>
						<td class="text-right whitespace-nowrap">{duration(l.latency_ms)}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	{#if error}<p class="mt-4 text-danger" role="alert">{error}</p>{/if}
	{#if list.more}<div class="mt-4 text-center"><button class="btn" disabled={busy} onclick={more}>Load more</button></div>{/if}
{:else}
	<div class="panel p-10 text-center">
		<p class="font-medium">{filtered ? 'No requests match these filters' : 'No requests in this period'}</p>
		<p class="mt-1 text-muted">{filtered ? 'Try a longer period or fewer filters.' : 'They show up here within a second of finishing.'}</p>
	</div>
{/if}

{#if opened}
	<LogPanel
		id={opened} {href} {follow} canSettings={data.me.can('settings')} onclose={close}
		newer={place > 0 ? () => show(logs[place - 1].id) : undefined}
		older={place >= 0 && place < logs.length - 1 ? () => show(logs[place + 1].id) : undefined}
	/>
{/if}
