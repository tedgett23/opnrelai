<script lang="ts">
	import { count, duration, money, time } from '#lib/api.ts';
	import { conversation, parse } from '#lib/conversation.ts';
	import Copy from '#lib/components/Copy.svelte';
	import Status from '#lib/components/Status.svelte';
	import { ArrowLeft, Brain, CodeXml, CornerDownRight, ImageIcon, Wrench } from '@lucide/svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	const log = $derived(data.log);
	const request = $derived(parse(log.request));
	const response = $derived(parse(log.response));
	const isScript = $derived(log.api === 'tools/code');
	const isTool = $derived(isScript || log.api === 'tools/call');
	const code = $derived(isScript ? (request as { code?: string } | null)?.code : undefined);
	const talk = $derived(isTool ? { messages: [], tools: [], settings: [] } : conversation(request, response));
	/** What a tool returned. An error from the server has no content, only a message. */
	type Item = { type?: string; text?: string; data?: string; mimeType?: string };
	const result = $derived((isTool ? response : null) as { content?: Item[]; structuredContent?: unknown; isError?: boolean; message?: string } | null);
	// The same data often comes twice, as text and as an object.
	const structured = $derived(result?.structuredContent !== undefined && !result.content?.some((c) => c.type === 'text') ? JSON.stringify(result.structuredContent, null, 2) : null);
	const headers = $derived((parse(log.headers) ?? []) as [string, string][]);
	const pretty = (text: string, parsed: unknown) => (parsed === null ? text : JSON.stringify(parsed, null, 2));
	const raw = $derived([['Request', log.request, request], ['Response', log.response, response]] as const);

	const facts = $derived(
		(
			[
				['Time', time(log.ts)],
				['Virtual key', log.key_name],
				['Team', log.team],
				['Person', log.person],
				['Endpoint', isScript ? 'MCP code mode' : isTool ? 'MCP tool call' : `/v1${log.api}${log.streamed ? ', streamed' : ''}`],
				['Answered by', log.provider && !isTool ? `${log.provider}/${log.model}` : null],
				['Tool calls', isScript ? count(log.calls.length) : null],
				['Duration', duration(log.latency_ms)],
				['First output after', log.ttft_ms === null ? null : duration(log.ttft_ms)],
				['Input tokens', log.input_tokens === null ? null : count(log.input_tokens) + (log.cache_read_tokens ? ` (${count(log.cache_read_tokens)} from cache)` : '')],
				['Written to cache', log.cache_write_tokens ? count(log.cache_write_tokens) : null],
				['Output tokens', log.output_tokens === null ? null : count(log.output_tokens) + (log.reasoning_tokens ? ` (${count(log.reasoning_tokens)} reasoning)` : '')],
				['Cost', log.cost_nanos === null ? (log.input_tokens === null ? null : 'No price is known for this model') : money(log.cost_nanos)]
			] as [string, string | null][]
		).filter(([, v]) => v !== null)
	);
	const ROLES: Record<string, string> = { system: 'System', developer: 'Developer', user: 'User', assistant: 'Assistant', tool: 'Tool' };

	// Back returns to the filtered list when that is where the reader came from.
	function back(e: MouseEvent) {
		if (history.length > 1 && !e.metaKey && !e.ctrlKey) {
			e.preventDefault();
			history.back();
		}
	}
</script>

<a href="/logs" onclick={back} class="mb-4 inline-flex items-center gap-1.5 text-muted hover:text-ink"><ArrowLeft size={14} />Logs</a>
<header class="mb-6 flex flex-wrap items-center gap-x-4 gap-y-1">
	<h1 class="text-xl font-semibold break-all">{log.requested_model}</h1>
	<Status {log} />
</header>

<div class="grid items-start gap-6 lg:grid-cols-[1fr_18rem]">
	<aside class="panel p-4 lg:order-last">
		<dl class="space-y-3">
			{#each facts as [name, value] (name)}<div><dt class="text-xs text-muted">{name}</dt><dd class="break-words">{value}</dd></div>{/each}
		</dl>
		{#if talk.settings.length}
			<dl class="mt-4 space-y-3 border-t border-line pt-4">
				{#each talk.settings as [name, value] (name)}<div><dt class="font-mono text-xs text-muted">{name}</dt><dd class="line-clamp-4 break-words">{value}</dd></div>{/each}
			</dl>
		{/if}
	</aside>

	<div class="min-w-0 space-y-4">
		{#if log.error}<p class="panel border-danger/40 p-4 break-words text-danger">{log.error}</p>{/if}

		{#if log.attempts.length > 1}
			<section class="panel overflow-x-auto">
				<h2 class="px-4 pt-4 font-medium">Attempts</h2>
				<table class="w-full">
					<thead><tr><th>Provider and model</th><th>Result</th><th class="text-right">Duration</th></tr></thead>
					<tbody>
						{#each log.attempts as a, i (i)}
							<tr><td class="break-all">{a.provider}/{a.model}</td><td class={a.error ? 'text-danger' : 'text-muted'}>{a.status ?? 'No answer'}{#if a.error}<span class="block text-xs break-words">{a.error}</span>{/if}</td><td class="text-right whitespace-nowrap tabular-nums">{duration(a.ms)}</td></tr>
						{/each}
					</tbody>
				</table>
			</section>
		{/if}

		{#if log.hidden}
			<div class="panel p-10 text-center"><p class="font-medium">You cannot read {isTool ? 'this call' : 'this conversation'}</p><p class="mt-1 text-muted">Your role shows usage without what was said.</p></div>
		{:else if !log.has_content}
			<div class="panel p-10 text-center">
				<p class="font-medium">{isTool ? 'What was sent and returned was not saved' : 'The conversation was not saved'}</p>
				<p class="mt-1 text-muted">Saving prompts and responses was off when this request was made.{#if data.me.can('settings')} <a class="text-accent underline underline-offset-2" href="/settings">Open settings</a>{/if}</p>
			</div>
		{/if}

		{#if talk.tools.length}
			<details class="panel p-4">
				<summary class="cursor-pointer font-medium">{talk.tools.length === 1 ? '1 tool' : `${talk.tools.length} tools`} available</summary>
				<div class="mt-3 space-y-3">
					{#each talk.tools as t, i (i)}
						<details><summary class="cursor-pointer font-mono text-xs">{t.name}</summary>
							{#if t.description}<p class="mt-2 whitespace-pre-wrap text-muted">{t.description}</p>{/if}
							<pre class="mt-2 overflow-x-auto rounded-md bg-page p-3 font-mono text-xs">{t.schema}</pre>
						</details>
					{/each}
				</div>
			</details>
		{/if}

		{#each talk.messages as m, i (i)}
			<article class={['panel p-4', m.isReply && 'border-accent/50']}>
				<h2 class={['mb-2 text-xs font-semibold', m.role === 'assistant' ? 'text-accent' : 'text-muted']}>{ROLES[m.role] ?? m.role}</h2>
				<div class="space-y-3">
					{#each m.parts as p, j (j)}
						{#if p.type === 'text'}
							<!-- Long system prompts would push the conversation off the screen. -->
							{#if m.role === 'system' && p.text.length > 600}
								<details><summary class="cursor-pointer break-words">{p.text.slice(0, 200)}… <span class="text-accent">Show all</span></summary><p class="mt-2 break-words whitespace-pre-wrap">{p.text}</p></details>
							{:else}<p class="leading-relaxed break-words whitespace-pre-wrap">{p.text}</p>{/if}
						{:else if p.type === 'reasoning'}
							<details class="text-muted"><summary class="cursor-pointer"><Brain size={14} class="mr-1 inline" />Reasoning</summary><p class="mt-2 border-l-2 border-line pl-3 break-words whitespace-pre-wrap">{p.text}</p></details>
						{:else if p.type === 'call'}
							<div class="rounded-md border border-line">
								<p class="flex items-center gap-2 px-3 py-2 font-mono text-xs"><Wrench size={14} class="shrink-0 text-accent" /><span class="font-semibold break-all">{p.name}</span></p>
								<pre class="max-h-80 overflow-auto border-t border-line bg-page p-3 font-mono text-xs">{p.input}</pre>
							</div>
						{:else if p.type === 'result'}
							<div class="rounded-md border border-line">
								<p class={['flex items-center gap-2 px-3 py-2 text-xs', p.failed ? 'text-danger' : 'text-muted']}><CornerDownRight size={14} />{p.failed ? 'Tool failed' : 'Tool result'}</p>
								<pre class="max-h-80 overflow-auto border-t border-line bg-page p-3 font-mono text-xs break-words whitespace-pre-wrap">{p.text}</pre>
							</div>
						{:else if p.type === 'image'}
							{#if p.src}<img src={p.src} alt="Sent with the message" class="max-h-80 rounded-md border border-line" />{:else}<p class="flex items-center gap-2 text-muted"><ImageIcon size={14} />Image hosted elsewhere. Its address is in the raw request.</p>{/if}
						{:else}
							<details><summary class="cursor-pointer font-mono text-xs">{p.label}</summary><pre class="mt-2 max-h-80 overflow-auto rounded-md bg-page p-3 font-mono text-xs">{p.json}</pre></details>
						{/if}
					{/each}
				</div>
			</article>
		{/each}

		{#if log.parent_id}<p class="panel p-4">A <a class="text-accent underline underline-offset-2" href="/logs/{log.parent_id}">script</a> made this call.</p>{/if}
		{#if code}
			<section class="panel p-4">
				<h2 class="mb-2 flex items-center gap-2 text-xs font-semibold text-muted"><CodeXml size={14} />Script</h2>
				<pre class="max-h-[32rem] overflow-auto rounded-md bg-page p-3 font-mono text-xs">{code}</pre>
			</section>
		{/if}
		{#if log.calls.length}
			<section class="panel relative overflow-x-auto">
				<h2 class="flex items-center gap-2 px-4 pt-4 text-xs font-semibold text-muted"><Wrench size={14} />Calls it made</h2>
				<table class="w-full">
					<thead><tr><th>Tool</th><th>Result</th><th class="text-right">Duration</th></tr></thead>
					<tbody class="tabular-nums">
						{#each log.calls as c (c.id)}
							<tr class="relative hover:bg-page"><td class="break-all"><a href="/logs/{c.id}" class="after:absolute after:inset-0">{c.requested_model}</a></td><td><Status log={c} /></td><td class="text-right whitespace-nowrap">{duration(c.latency_ms)}</td></tr>
						{/each}
					</tbody>
				</table>
			</section>
		{/if}

		{#if isTool && !code && log.request}
			<section class="panel p-4">
				<h2 class="mb-2 flex items-center gap-2 text-xs font-semibold text-muted"><Wrench size={14} />Arguments</h2>
				<pre class="max-h-96 overflow-auto rounded-md bg-page p-3 font-mono text-xs">{pretty(log.request, request)}</pre>
			</section>
		{/if}
		{#if result}
			<section class="panel border-accent/50 p-4">
				<h2 class={['mb-2 flex items-center gap-2 text-xs font-semibold', result.isError || result.message ? 'text-danger' : 'text-accent']}><CornerDownRight size={14} />{result.isError || result.message ? 'Tool failed' : 'Result'}</h2>
				<div class="space-y-3">
					{#each result.content ?? [] as c, i (i)}
						{#if c.type === 'text'}<pre class="max-h-[32rem] overflow-auto font-mono text-xs break-words whitespace-pre-wrap">{c.text}</pre>
						{:else if c.type === 'image' && c.mimeType?.startsWith('image/')}<img src="data:{c.mimeType};base64,{c.data}" alt="Returned by the tool" class="max-h-80 rounded-md border border-line" />
						{:else}<details><summary class="cursor-pointer font-mono text-xs">{c.type}</summary><pre class="mt-2 max-h-80 overflow-auto rounded-md bg-page p-3 font-mono text-xs">{JSON.stringify(c, null, 2)}</pre></details>{/if}
					{/each}
					{#if structured}<pre class="max-h-[32rem] overflow-auto rounded-md bg-page p-3 font-mono text-xs">{structured}</pre>{/if}
					{#if result.message}<p class="break-words">{result.message}</p>{/if}
				</div>
			</section>
		{/if}

		{#each raw as [name, text, parsed] (name)}
			{#if text}
				<details class="panel p-4">
					<summary class="cursor-pointer font-medium">Raw {name.toLowerCase()}</summary>
					<div class="mt-3 mb-2"><Copy {text} label="Copy" /></div>
					<pre class="max-h-[32rem] overflow-auto rounded-md bg-page p-3 font-mono text-xs">{pretty(text, parsed)}</pre>
				</details>
			{/if}
		{/each}
		{#if headers.length}
			<details class="panel p-4">
				<summary class="cursor-pointer font-medium">Request headers</summary>
				<dl class="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 font-mono text-xs">{#each headers as [n, v], i (i)}<dt class="text-muted">{n}</dt><dd class="break-all">{v}</dd>{/each}</dl>
			</details>
		{/if}
	</div>
</div>
