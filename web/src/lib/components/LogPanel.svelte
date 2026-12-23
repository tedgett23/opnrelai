<script lang="ts">
	// One log, over the right side of the list.
	import { fly } from 'svelte/transition';
	import { prefersReducedMotion } from 'svelte/motion';
	import { api, count, duration, message, money, time, type LogDetail } from '#lib/api.ts';
	import { conversation, parse, stopReason, type Part } from '#lib/conversation.ts';
	import Code from '#lib/components/Code.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import Status from '#lib/components/Status.svelte';
	import { ChevronDown, ChevronUp, ImageIcon, X } from '@lucide/svelte';
	type Props = {
		id: string;
		canSettings: boolean;
		/** The address of another log, keeping the filters. */
		href: (id: string) => string;
		follow: (e: MouseEvent, id: string) => void;
		/** Undefined at either end of the list. */
		newer?: () => void;
		older?: () => void;
		onclose: () => void;
	};
	let { id, canSettings, href, follow, newer, older, onclose }: Props = $props();

	// The last log stays up while the next one loads.
	let log = $state.raw<LogDetail | null>(null), error = $state('');
	let body = $state<HTMLElement>();
	$effect(() => {
		let current = true;
		error = '';
		api<LogDetail>(`/logs/${id}`).then(
			(l) => {
				if (!current) return;
				log = l;
				body?.scrollTo(0, 0);
			},
			(e) => {
				if (!current) return;
				log = null;
				error = message(e);
			}
		);
		return () => (current = false);
	});

	const KINDS: Record<string, string> = {
		'/chat/completions': 'Chat', '/completions': 'Completion', '/responses': 'Responses', '/responses/compact': 'Compaction', '/embeddings': 'Embeddings', '/messages': 'Messages',
		'/messages/count_tokens': 'Token count', 'tools/call': 'MCP tool', 'tools/code': 'MCP script'
	};
	const request = $derived(parse(log?.request ?? null));
	const response = $derived(parse(log?.response ?? null));
	const isScript = $derived(log?.api === 'tools/code');
	const isTool = $derived(isScript || log?.api === 'tools/call');
	const talk = $derived(isTool ? { messages: [], tools: [], settings: [] } : conversation(request, response));
	const code = $derived(isScript ? (request as { code?: string } | null)?.code : undefined);

	/** What a tool returned. An error from the server has no content, only a message. */
	type Item = { type?: string; text?: string; data?: string; mimeType?: string };
	const result = $derived((isTool ? response : null) as { content?: Item[]; structuredContent?: unknown; isError?: boolean; message?: string } | null);
	const failed = $derived(Boolean(result?.isError || result?.message));
	// The same data often comes twice, as text and as an object.
	const structured = $derived(result?.structuredContent !== undefined && !result.content?.some((c) => c.type === 'text') ? JSON.stringify(result.structuredContent) : null);

	const ROLES: Record<string, string> = { system: 'System', developer: 'Developer', user: 'User', assistant: 'Assistant', tool: 'Tool' };
	const LOOKS = {
		quiet: { dot: 'bg-muted', box: 'border-line bg-page' },
		user: { dot: 'bg-sky', box: 'border-sky/40 bg-sky/8' },
		reasoning: { dot: 'bg-accent', box: 'border-accent/40 bg-accent/8 text-muted' },
		assistant: { dot: 'bg-ink', box: 'border-line bg-panel' },
		tool: { dot: 'bg-mint', box: '' }
	};
	/** Each thing said or done, in order. */
	type Step = { title: string; note: string; look: keyof typeof LOOKS; part: Part };
	const steps = $derived.by(() => {
		const out: (Step & { isReply: boolean })[] = [];
		for (const m of talk.messages) {
			for (const part of m.parts) {
				const text = part.type === 'text' ? part.text : '';
				const rows = text.split('\n').length;
				const note = text ? `${count(rows)} line${rows === 1 ? '' : 's'}` : '';
				const said = m.role === 'user' ? 'user' : m.role === 'assistant' ? 'assistant' : 'quiet';
				if (part.type === 'reasoning') out.push({ title: 'Reasoning', note, look: 'reasoning', part, isReply: m.isReply });
				else if (part.type === 'call') out.push({ title: 'Tool call', note: part.name, look: 'tool', part, isReply: m.isReply });
				else if (part.type === 'result') out.push({ title: part.failed ? 'Tool failed' : 'Tool result', note, look: 'tool', part, isReply: m.isReply });
				else out.push({ title: ROLES[m.role] ?? m.role, note, look: said, part, isReply: m.isReply });
			}
		}
		const thought = out.findLast((s) => s.isReply && s.look === 'reasoning');
		if (thought && log?.reasoning_tokens) thought.note = `${count(log.reasoning_tokens)} tokens`;
		return out;
	});

	const headers = $derived((parse(log?.headers ?? null) ?? []) as [string, string][]);
	type Facts = [string, string | null | undefined][];
	/** The dropdown. Whatever is not known is left out. */
	const details = $derived.by(() => {
		if (!log) return [];
		const number = (n: number | null) => (n ? count(n) : null);
		const groups: [string, Facts][] = [
			['Timings', [
				['Started', time(log.ts)],
				['Finished', time(new Date(Date.parse(log.ts) + log.latency_ms).toISOString())],
				['Duration', `${count(log.latency_ms)} ms`],
				['First output after', log.ttft_ms === null ? null : `${count(log.ttft_ms)} ms`]
			]],
			['Request', [
				[isTool ? 'Tool' : 'Asked for', log.requested_model],
				['Answered by', log.provider && !isTool ? `${log.provider}/${log.model}` : null],
				['Endpoint', isTool ? '/mcp' : `/v1${log.api}`],
				['Streamed', isTool ? null : log.streamed ? 'Yes' : 'No'],
				['Stop reason', isTool ? null : stopReason(response)],
				['Virtual key', log.key_name],
				['Team', log.team],
				['Person', log.person]
			]],
			['Tokens', [
				['Input', log.input_tokens === null ? null : count(log.input_tokens)],
				['Read from cache', number(log.cache_read_tokens)],
				['Written to cache', number(log.cache_write_tokens)],
				['Output', log.output_tokens === null ? null : count(log.output_tokens)],
				['Reasoning', number(log.reasoning_tokens)],
				['Total', log.input_tokens === null ? null : count(log.input_tokens + (log.output_tokens ?? 0))]
			]],
			['Parameters', talk.settings]
		];
		return groups.map(([name, facts]) => [name, facts.filter(([, v]) => v)] as const).filter(([, facts]) => facts.length);
	});

	const tabs = $derived.by((): [string, number | null][] => {
		if (!log) return [];
		const raw: [string, null][] = log.request || log.response ? [['Raw JSON', null]] : [];
		if (isTool) return [['Execution', null], ...(isScript ? [['Calls', log.calls.length] as [string, number]] : []), ...raw];
		return [['Messages', steps.length], ...(talk.tools.length ? [['Tools', talk.tools.length] as [string, number]] : []), ['Routing', log.attempts.length], ...raw];
	});
	// Kept while stepping through logs, for as long as they have it.
	let chosen = $state('');
	const tab = $derived(tabs.some(([name]) => name === chosen) ? chosen : (tabs[0]?.[0] ?? ''));
	function step(e: KeyboardEvent & { currentTarget: HTMLElement }) {
		const by = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
		if (!by) return;
		e.preventDefault();
		const next = (tabs.findIndex(([name]) => name === tab) + by + tabs.length) % tabs.length;
		chosen = tabs[next][0];
		(e.currentTarget.children[next] as HTMLElement).focus();
	}
	let openTools = $state<Record<string, boolean>>({});

	const open = (el: HTMLDialogElement) => el.showModal();
	const slide = $derived({ x: prefersReducedMotion.current ? 0 : 480, duration: prefersReducedMotion.current ? 0 : 200 });
</script>

{#snippet stat(name: string, value: string, note: string | null = null)}
	<div class="flex-1 bg-panel p-4 last:odd:col-span-2">
		<dt class="text-xs text-muted">{name}</dt>
		<dd class="mt-1 text-base font-semibold wrap-anywhere tabular-nums">{value}</dd>
		{#if note}<dd class="mt-0.5 text-xs whitespace-nowrap text-muted">{note}</dd>{/if}
	</div>
{/snippet}
{#snippet notice(title: string, text: string, link = false)}
	<div class="rounded-lg border border-line p-8 text-center">
		<p class="font-medium">{title}</p>
		<p class="mt-1 text-muted">{text}{#if link} <a class="text-accent underline underline-offset-2" href="/settings">Open settings</a>{/if}</p>
	</div>
{/snippet}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
	{@attach open}
	transition:fly={slide}
	{onclose}
	oncancel={(e) => { e.preventDefault(); onclose(); }}
	onclick={(e) => e.target === e.currentTarget && onclose()}
	aria-label="Request details"
	class="fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-full max-w-3xl border-l border-line bg-panel text-ink shadow-xl backdrop:bg-black/50"
>
	<div class="flex h-full flex-col">
		<header class="flex items-center gap-1 border-b border-line px-4 py-3">
			<button class="icon-btn" disabled={!newer} onclick={newer} aria-label="Newer request" title="Newer"><ChevronUp size={18} /></button>
			<button class="icon-btn" disabled={!older} onclick={older} aria-label="Older request" title="Older"><ChevronDown size={18} /></button>
			<h2 class="ml-2 flex-1 text-base font-semibold">Request details</h2>
			<button class="icon-btn" onclick={onclose} aria-label="Close" title="Close"><X size={18} /></button>
		</header>

		<div class="min-h-0 flex-1 space-y-4 overflow-y-auto p-4 sm:p-5" bind:this={body}>
			{#if error}<p class="text-danger" role="alert">{error}</p>{/if}
			{#if log}
				<section class="overflow-hidden rounded-xl border border-line">
					<div class="space-y-3 p-4">
						<div class="flex flex-wrap items-center gap-2">
							<span class="rounded-md bg-tint px-2 py-0.5 text-xs font-semibold text-accent">{KINDS[log.api] ?? log.api}</span>
							<span class="rounded-md border border-line px-2 py-0.5 text-xs"><Status {log} /></span>
							{#if log.provider && !isTool}<span class="ml-auto rounded-md border border-line px-2 py-0.5 text-xs font-medium">{log.provider}</span>{/if}
						</div>
						<p class="text-lg leading-snug font-semibold wrap-anywhere">{log.requested_model}</p>
						<dl class="grid grid-cols-[auto_1fr] items-center gap-x-6 gap-y-1">
							<dt class="text-xs text-muted">Request</dt><dd class="flex min-w-0 items-center gap-1 font-mono text-xs"><span class="wrap-anywhere">{log.id}</span><Copy text={log.id} small /></dd>
							<dt class="text-xs text-muted">Key</dt><dd>{log.key_name}</dd>
							{#if log.parent_id}<dt class="text-xs text-muted">Made by</dt><dd><a class="text-accent underline underline-offset-2" href={href(log.parent_id)} onclick={(e) => log?.parent_id && follow(e, log.parent_id)} data-sveltekit-preload-data="false">A script</a></dd>{/if}
						</dl>
					</div>
					<dl class="grid grid-cols-2 gap-px border-t border-line bg-line sm:flex">
						{@render stat('Duration', duration(log.latency_ms), time(log.ts))}
						{#if isTool}
							{#if isScript}{@render stat('Tool calls', count(log.calls.length))}{/if}
							{#if log.provider}{@render stat('Server', log.provider)}{/if}
							{#if log.person || log.team}{@render stat(log.person ? 'Person' : 'Team', log.person ?? log.team ?? '', log.person && log.team ? `Team ${log.team}` : null)}{/if}
						{:else}
							{@render stat('First output', log.ttft_ms === null ? '–' : duration(log.ttft_ms))}
							{@render stat('Tokens in / out', log.input_tokens === null ? '–' : `${count(log.input_tokens)} / ${count(log.output_tokens ?? 0)}`, log.cache_read_tokens ? `${count(log.cache_read_tokens)} from cache` : null)}
							{@render stat('Cost', log.cost_nanos === null ? '–' : money(log.cost_nanos), log.cost_nanos === null && log.input_tokens !== null ? 'Price not known' : null)}
						{/if}
					</dl>
				</section>

				{#if log.error}<p class="rounded-lg border border-danger/40 bg-danger/8 p-3 wrap-anywhere text-danger">{log.error}</p>{/if}

				<details class="group rounded-xl border border-line">
					<summary class="flex cursor-pointer list-none items-center gap-2 px-4 py-3 [&::-webkit-details-marker]:hidden">
						<span class="font-semibold whitespace-nowrap">More details</span>
						<span class="ml-auto truncate text-xs text-muted">{[...details.map(([name]) => name), ...(headers.length ? ['Headers'] : [])].join(', ').toLowerCase()}</span>
						<ChevronDown size={16} class="shrink-0 text-muted transition-transform group-open:rotate-180" />
					</summary>
					<div class="divide-y divide-line border-t border-line px-4">
						{#each details as [name, facts] (name)}
							<section class="py-4">
								<h3 class="mb-3 font-semibold">{name}</h3>
								<dl class="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-3">
									{#each facts as [k, v] (k)}<div class="min-w-0"><dt class={['text-xs text-muted', name === 'Parameters' && 'font-mono']}>{k}</dt><dd class="mt-0.5 line-clamp-6 wrap-anywhere">{v}</dd></div>{/each}
								</dl>
							</section>
						{/each}
						{#if headers.length}
							<section class="py-4">
								<h3 class="mb-3 font-semibold">Headers</h3>
								<dl class="grid grid-cols-[minmax(6rem,auto)_1fr] gap-x-6 gap-y-1.5 font-mono text-xs">{#each headers as [n, v], i (i)}<dt class="wrap-anywhere text-muted">{n}</dt><dd class="wrap-anywhere">{v}</dd>{/each}</dl>
							</section>
						{/if}
					</div>
				</details>

				<!-- svelte-ignore a11y_interactive_supports_focus -->
				<div class="flex max-w-full gap-1 overflow-x-auto rounded-lg bg-page p-1 sm:w-fit" role="tablist" aria-label="Parts of the request" onkeydown={step}>
					{#each tabs as [name, n] (name)}
						<button role="tab" id="tab-{name}" aria-selected={tab === name} aria-controls="log-tab" tabindex={tab === name ? 0 : -1} onclick={() => (chosen = name)}
							class={['flex items-center gap-2 rounded-md px-3 py-1.5 font-medium whitespace-nowrap', tab === name ? 'bg-panel shadow-sm ring-1 ring-line' : 'text-muted hover:text-ink']}
						>{name}{#if n !== null}<span class="rounded bg-tint px-1.5 text-xs text-accent tabular-nums">{count(n)}</span>{/if}</button>
					{/each}
				</div>

				<div id="log-tab" role="tabpanel" aria-labelledby="tab-{tab}" class="space-y-4">
					{#if tab === 'Messages' || tab === 'Execution'}
						{#if log.hidden}{@render notice(`You cannot read ${isTool ? 'this call' : 'this conversation'}`, 'Your role shows usage without what was said.')}
						{:else if !log.has_content}{@render notice(isTool ? 'What was sent and returned was not saved' : 'The conversation was not saved', 'Saving prompts and responses was off when this request was made.', canSettings)}
						{:else if tab === 'Messages' && !steps.length}{@render notice('No messages to show', 'What was saved is under Raw JSON.')}{/if}
					{/if}

					{#if tab === 'Messages' && steps.length}
						<ol>
							{#each steps as s, i (i)}
								<li class="relative pb-5 pl-6 last:pb-0 not-last:before:absolute not-last:before:top-3 not-last:before:-bottom-1.5 not-last:before:left-[3.5px] not-last:before:w-px not-last:before:bg-line">
									<span class={['absolute top-1.5 left-0 size-2 rounded-full', LOOKS[s.look].dot]}></span>
									<h3 class="mb-1.5 flex flex-wrap items-baseline gap-x-2 text-xs"><span class="font-semibold">{s.title}</span><span class={['wrap-anywhere text-muted', s.part.type === 'call' && 'font-mono']}>{s.note}</span></h3>
									{#if s.part.type === 'text' || s.part.type === 'reasoning'}
										<div class={['max-h-[32rem] overflow-auto rounded-lg border p-3 leading-relaxed wrap-anywhere whitespace-pre-wrap', LOOKS[s.look].box]}>{s.part.text}</div>
									{:else if s.part.type === 'call'}<Code title="Arguments" text={s.part.input} />
									{:else if s.part.type === 'result'}<Code title="Result" text={s.part.text} failed={s.part.failed} />
									{:else if s.part.type === 'image'}
										{#if s.part.src}<img src={s.part.src} alt="Sent with the message" class="max-h-80 rounded-lg border border-line" />{:else}<p class="flex items-center gap-2 text-muted"><ImageIcon size={14} />Image hosted elsewhere. Its address is under Raw JSON.</p>{/if}
									{:else}<Code title={s.part.label} text={s.part.json} />{/if}
								</li>
							{/each}
						</ol>
					{:else if tab === 'Tools'}
						<ul class="divide-y divide-line rounded-lg border border-line">
							{#each talk.tools as t, i (i)}
								<li class="p-3">
									<div class="flex items-start justify-between gap-3">
										<div class="min-w-0"><p class="font-mono text-xs font-semibold wrap-anywhere">{t.name}</p>{#if t.description}<p class={['mt-1 wrap-anywhere whitespace-pre-wrap text-muted', !openTools[t.name] && 'line-clamp-2']}>{t.description}</p>{/if}</div>
										<button class="shrink-0 text-xs text-accent" aria-expanded={openTools[t.name] ?? false} onclick={() => (openTools[t.name] = !openTools[t.name])}>{openTools[t.name] ? 'Less' : 'More'}</button>
									</div>
									{#if openTools[t.name]}<div class="mt-3"><Code title="Input" text={t.schema} /></div>{/if}
								</li>
							{/each}
						</ul>
					{:else if tab === 'Routing'}
						{#if log.attempts.length}
							<ol class="divide-y divide-line rounded-lg border border-line">
								{#each log.attempts as a, i (i)}
									<li class="flex items-start gap-3 p-3">
										<span class="grid size-5 shrink-0 place-items-center rounded-full bg-tint text-xs font-semibold text-accent">{i + 1}</span>
										<div class="min-w-0 flex-1"><p class="font-medium wrap-anywhere">{a.provider}/{a.model}</p>{#if a.error}<p class="mt-0.5 text-xs wrap-anywhere text-danger">{a.error}</p>{/if}</div>
										<span class={['text-xs whitespace-nowrap tabular-nums', a.error ? 'text-danger' : 'text-muted']}>{a.status ?? 'No answer'} · {duration(a.ms)}</span>
									</li>
								{/each}
							</ol>
							<p class="hint">Providers tried, in order. The time is how long each took to start answering or fail.</p>
						{:else}{@render notice('No provider was tried', 'The request was refused before it got that far.')}{/if}
					{:else if tab === 'Execution'}
						{#if code}<Code title="Script" text={code} />{:else if log.request}<Code title="Arguments" text={log.request} />{/if}
						{#each result?.content ?? [] as c, i (i)}
							{#if c.type === 'text'}<Code title={failed ? 'Tool failed' : 'Result'} text={c.text ?? ''} {failed} />
							{:else if c.type === 'image' && c.mimeType?.startsWith('image/')}<img src="data:{c.mimeType};base64,{c.data}" alt="Returned by the tool" class="max-h-80 rounded-lg border border-line" />
							{:else}<Code title={c.type ?? 'Result'} text={JSON.stringify(c)} />{/if}
						{/each}
						{#if log.response && !result}<Code title="Result" text={log.response} />{/if}
						{#if structured}<Code title="Result" text={structured} {failed} />{/if}
						{#if result?.message}<Code title="Tool failed" text={result.message} failed />{/if}
					{:else if tab === 'Calls'}
						{#if log.calls.length}
							<ul class="divide-y divide-line rounded-lg border border-line">
								{#each log.calls as c (c.id)}
									<li class="relative flex items-center gap-4 p-3 hover:bg-page"><a href={href(c.id)} onclick={(e) => follow(e, c.id)} data-sveltekit-preload-data="false" class="min-w-0 flex-1 font-medium wrap-anywhere after:absolute after:inset-0">{c.requested_model}</a><Status log={c} /><span class="text-muted tabular-nums">{duration(c.latency_ms)}</span></li>
								{/each}
							</ul>
						{:else}{@render notice('No calls', 'This script did not call any tools.')}{/if}
					{:else if tab === 'Raw JSON'}
						{#if log.request}<Code title="Request" text={log.request} />{/if}
						{#if log.response}<Code title="Response" text={log.response} />{/if}
					{/if}
				</div>
			{:else if !error}<p class="text-muted" role="status">Loading…</p>{/if}
		</div>
	</div>
</dialog>
