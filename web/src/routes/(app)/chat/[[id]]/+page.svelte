<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { onDestroy, tick, untrack } from 'svelte';
	import { api, chatReply, count, message, money, type Chat, type ChatFile, type ChatMessage, type ChatOptions } from '#lib/api.ts';
	import { MAX_FILES, readFile } from '#lib/files.ts';
	import Copy from '#lib/components/Copy.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Markdown from '#lib/components/Markdown.svelte';
	import { ArrowDown, ArrowUp, Clock, FoldVertical, Ghost, LoaderCircle, Paperclip, Pencil, RefreshCw, Square, X } from '@lucide/svelte';
	import Call from './Call.svelte';
	import Files from './Files.svelte';
	import History from './History.svelte';
	import ModelPicker from './ModelPicker.svelte';
	import TeamPicker from './TeamPicker.svelte';
	import ThinkingPicker from './ThinkingPicker.svelte';
	import ToolPicker from './ToolPicker.svelte';
	import type { PageProps } from './$types';
	let { data }: PageProps = $props();

	// ---- What was used last, in this browser ----
	const read = (key: string): string[] => {
		try {
			const v = JSON.parse(localStorage.getItem(key) ?? '[]');
			return Array.isArray(v) ? v : [];
		} catch {
			return [];
		}
	};
	const MODELS = 'opnrelai-chat-models', SERVERS = 'opnrelai-chat-servers', TEAM = 'opnrelai-chat-team';
	let recent = $state(read(MODELS));

	let options = $state<ChatOptions | null>(null), problem = $state('');
	let id = $state<string | null>(null), messages = $state<ChatMessage[]>([]), cost = $state<number | null>(null);
	let model = $state(''), effort = $state<string | null>(null), servers = $state<string[]>([]), allowed = $state<string[]>([]);
	let temporary = $state(false), busy = $state(false), notice = $state('');
	/** The reply so far. */
	let live = $state({ text: '', thinking: '', calling: false, compacting: false });
	let draft = $state(''), editing = $state<number | null>(null), answers = $state<Record<string, boolean>>({});
	/** Large, and never changed in place. */
	let files = $state.raw<ChatFile[]>([]), reading = $state(0), dragging = $state(false);
	let showHistory = $state(false), choosing = $state(false), showContext = $state(false);
	let history: History;
	let box: HTMLTextAreaElement, scroller: HTMLElement, chooser: HTMLInputElement;

	const known = $derived(options?.models.find((m) => m.id === model));
	const usable = $derived(options?.servers.filter((s) => s.connected && s.tools > 0).map((s) => s.name) ?? []);

	/** Which team pays, for people in several. It decides what there is to choose from. */
	let team = $state<string | null>(null), loads = 0;
	async function payer(wanted: string | null | undefined, picked = false) {
		const load = ++loads;
		if (options && (options.teams.length < 2 || !wanted || options.team === wanted)) return void (team = options.team);
		team = wanted ?? null;
		try {
			const got = await api<ChatOptions>(`/chats/options${wanted ? `?team=${wanted}` : ''}`);
			if (load !== loads) return;
			options = got;
			team = got.team;
			problem = '';
			// What the other team could use may not be there for this one.
			if (!model || (picked && !got.models.some((m) => m.id === model))) model = usual();
			if (effort && !known?.thinking?.levels.includes(effort)) effort = null;
		} catch (e) {
			if (load === loads) problem = message(e);
		}
	}
	function pay(wanted: string) {
		localStorage.setItem(TEAM, JSON.stringify([wanted]));
		payer(wanted, true);
		box.focus();
	}
	/** A route is an administrator's own pick. Without one, any guess among hundreds of models would be a bad one. */
	function usual() {
		const all = options?.models ?? [];
		const last = recent.find((r) => all.some((m) => m.id === r));
		return last ?? all.find((m) => m.provider === null || all.length === 1)?.id ?? '';
	}

	// ---- Opening a chat ----
	let watching: ReturnType<typeof setTimeout>, abort: AbortController | null = null;
	onDestroy(leave);
	function leave() {
		clearTimeout(watching);
		// A saved chat is finished by the server regardless.
		abort?.abort();
		abort = null;
	}
	$effect(() => {
		const chat = data.chat;
		untrack(() => {
			// A new chat gets its address while its first reply comes in.
			if (chat && chat.id === id) return;
			reset();
			if (chat) open(chat);
			payer(chat?.team_id ?? read(TEAM)[0]);
		});
	});
	function reset() {
		leave();
		id = null;
		messages = [];
		cost = null;
		busy = temporary = showHistory = false;
		notice = '';
		live = { text: '', thinking: '', calling: false, compacting: false };
		editing = null;
		answers = {};
		allowed = [];
		effort = null;
		servers = read(SERVERS);
		if (options) model = usual();
		box?.focus();
	}
	function open(chat: Chat) {
		({ id, model, effort, servers, allowed } = chat);
		show(chat);
		stuck = true;
		tick().then(() => toEnd());
	}
	function show(chat: Chat) {
		messages = chat.messages;
		cost = chat.cost_nanos;
		busy = chat.busy;
		// Someone else is reading the reply as it comes in: another tab, or this one before it was closed.
		if (busy) watching = setTimeout(watch, 1000);
	}
	async function watch() {
		const asked = id;
		try {
			// What was asked is here already, and can have large files.
			const from = messages.findLastIndex((m) => m.role === 'user') + 1;
			let chat = await api<Chat>(`/chats/${asked}?from=${from}`);
			if (chat.busy) chat.messages = [...messages.slice(0, from), ...chat.messages];
			else chat = await api<Chat>(`/chats/${asked}`);
			if (id !== asked) return;
			notice = '';
			show(chat);
			if (!chat.busy) history?.refresh();
		} catch (e) {
			if (id !== asked) return;
			notice = message(e);
			watching = setTimeout(watch, 3000);
		}
	}
	async function start(temp = false) {
		if (page.url.pathname !== '/chat') await goto('/chat');
		reset();
		payer(read(TEAM)[0]);
		temporary = temp;
	}

	function pick(m: string) {
		model = m;
		// Another model may not have this level.
		if (effort && !known?.thinking?.levels.includes(effort)) effort = null;
		box.focus();
	}

	// ---- Asking ----
	async function ask(what: { text?: string; files?: ChatFile[]; keep?: number; answers?: Record<string, boolean>; compact?: boolean }) {
		if (busy || !model) return;
		busy = true;
		notice = '';
		live = { text: '', thinking: '', calling: false, compacting: false };
		const mine = (abort = new AbortController());
		const before = $state.snapshot(messages);
		const today = new Date().toLocaleDateString('en-US', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' });
		let accepted = false;
		const chosen = servers.filter((s) => usable.includes(s));
		try {
			const events = await chatReply({ chat: id, temporary, messages: temporary ? before : [], model, team, effort, servers: chosen, allowed, today, ...what }, mine.signal);
			accepted = true;
			recent = [model, ...recent.filter((r) => r !== model)].slice(0, 5);
			localStorage.setItem(MODELS, JSON.stringify(recent));
			if (what.keep !== undefined) messages = messages.slice(0, what.keep);
			if (what.text !== undefined) {
				draft = '';
				files = [];
			}
			editing = null;
			answers = {};
			stuck = true;
			await tick();
			toEnd();

			// Pieces come faster than they need to be drawn.
			let text = '', thinking = '', drawing: ReturnType<typeof setTimeout> | undefined, over = false;
			const draw = () => {
				drawing = undefined;
				live.text += text;
				live.thinking += thinking;
				text = thinking = '';
			};
			for await (const e of events) {
				if (abort !== mine) return;
				if (e.type === 'text') text += e.text;
				else if (e.type === 'thinking') thinking += e.text;
				else if (e.type === 'calling') live.calling = true;
				else if (e.type === 'compacting') live.compacting = true;
				else if (e.type === 'context') {
					const m = options?.models.find((m) => m.id === e.model);
					if (m) m.context = e.context;
				} else if (e.type === 'error') notice = e.message;
				else if (e.type === 'done') over = true;
				else if (e.type === 'chat') {
					id = e.id;
					history?.refresh();
					goto(`/chat/${e.id}`, { replace: true, reset: false });
				} else if (e.type === 'message') {
					clearTimeout(drawing);
					drawing = undefined;
					text = thinking = '';
					messages.push(e.message);
					if (e.message.cost_nanos != null) cost = (cost ?? 0) + e.message.cost_nanos;
					live = { text: '', thinking: '', calling: false, compacting: false };
				}
				if (text || thinking) drawing ??= setTimeout(draw, 40);
			}
			if (!over) throw new Error('The connection was lost.');
			busy = false;
			abort = null;
			if (id) history?.refresh();
		} catch (e) {
			// Stopped or left on purpose.
			if (abort !== mine) return;
			abort = null;
			// The server goes on without us, so catch up with it.
			if (id && accepted) return watch();
			busy = false;
			answers = {};
			notice = message(e);
		}
	}
	function send() {
		const text = draft.trim();
		if (reading || (!text && !files.length)) return;
		if (!model) choosing = true;
		else ask({ text, files, keep: editing ?? undefined });
	}
	async function attach(list: Iterable<File>) {
		notice = '';
		const chosen = [...list];
		const room = Math.max(0, MAX_FILES - files.length - reading);
		if (chosen.length > room) notice = `Attach up to ${MAX_FILES} files at a time.`;
		const mine = chosen.slice(0, room);
		reading += mine.length;
		// One at a time, as large pictures take a lot of memory.
		for (const f of mine) {
			try {
				files = [...files, await readFile(f)];
			} catch (e) {
				notice = message(e);
			}
			reading--;
		}
		box?.focus();
	}
	const hasFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');
	function paste(e: ClipboardEvent) {
		// Office programs add a picture of the text that was copied.
		if (!e.clipboardData?.files.length || e.clipboardData.types.includes('text/plain')) return;
		e.preventDefault();
		attach(e.clipboardData.files);
	}
	async function stop() {
		if (id) {
			try {
				await api(`/chats/${id}/stop`, 'POST');
			} catch (e) {
				notice = message(e);
			}
			return;
		}
		leave();
		if (live.text) messages.push({ role: 'assistant', content: live.text, model, stopped: true });
		live = { text: '', thinking: '', calling: false, compacting: false };
		busy = false;
	}
	function answer(call: { id: string; name: string }, yes: boolean, always: boolean) {
		answers[call.id] = yes;
		if (always) {
			allowed = [...allowed, call.name];
			for (const c of waiting) if (c.name === call.name) answers[c.id] = true;
		}
		// Several can wait at once. They go on together.
		if (waiting.every((c) => c.id in answers)) ask({ answers: $state.snapshot(answers) });
	}
	function edit(at: number) {
		editing = at;
		draft = messages[at].content;
		files = $state.snapshot(messages[at].files) ?? [];
		box.focus();
	}
	function key(e: KeyboardEvent) {
		// On a phone, Enter makes a new line. While typing in some languages, it picks a word.
		if (e.key !== 'Enter' || e.shiftKey || e.isComposing || matchMedia('(pointer: coarse)').matches) return;
		e.preventDefault();
		send();
	}

	// ---- What is shown ----
	const results = $derived(new Map(messages.filter((m) => m.role === 'tool').map((m) => [m.id, m])));
	const waiting = $derived(messages.findLast((m) => m.role === 'assistant')?.tool_calls?.filter((c) => !results.has(c.id)) ?? []);
	const lastUser = $derived(messages.findLastIndex((m) => m.role === 'user'));
	/** A question can take several replies with tools in between. Their sum goes below the last one. */
	const turns = $derived.by(() => {
		const out = new Map<number, { cost: number | null; tokens: number; ms: number; start: number }>();
		let turn = { cost: null as number | null, tokens: 0, ms: 0, start: 0 }, last = -1;
		const close = () => {
			if (last >= 0) out.set(last, turn);
		};
		messages.forEach((m, i) => {
			if (m.role === 'user') {
				close();
				turn = { cost: null, tokens: 0, ms: 0, start: i + 1 };
				last = -1;
			} else if (m.role === 'assistant') {
				last = i;
				if (m.cost_nanos != null) turn.cost = (turn.cost ?? 0) + m.cost_nanos;
				turn.tokens += m.output_tokens ?? 0;
				turn.ms += m.ms ?? 0;
			} else if (m.role === 'summary' && turn.start === i) {
				// Trying again does not need a new summary.
				turn.start = i + 1;
			}
		});
		close();
		return out;
	});
	const used = $derived.by(() => {
		const m = messages.findLast((m) => m.input_tokens || m.role === 'summary');
		return m?.role === 'summary' ? (m.size ?? 0) : m ? m.input_tokens! + (m.output_tokens ?? 0) : 0;
	});
	const full = $derived(known?.context ? Math.min(100, (100 * used) / known.context) : null);
	const percent = $derived(full === null ? '' : full > 0 && full < 1 ? '<1%' : `${Math.round(full)}%`);
	const contextHint = $derived(known?.context ? `Context: ${used.toLocaleString()} of ${known.context.toLocaleString()} tokens used` : `Context: ${used.toLocaleString()} tokens used. The size of this model's context is not known`);

	// Follows the reply, unless someone scrolled up to read.
	let stuck = $state(true);
	let top = 0;
	function scrolled() {
		const { scrollTop, scrollHeight, clientHeight } = scroller;
		// More text also moves the end away, so only going up counts as leaving it.
		stuck = scrollHeight - scrollTop - clientHeight < 60 || (stuck && scrollTop >= top);
		top = scrollTop;
	}
	const toEnd = () => scroller?.scrollTo({ top: scroller.scrollHeight });
	const follow = (el: HTMLElement) => {
		const seen = new ResizeObserver(() => stuck && toEnd());
		seen.observe(el);
		return () => seen.disconnect();
	};
</script>

<svelte:head><title>Chat · OpnRelAI</title></svelte:head>

<div class="relative flex h-full">
	<!-- Files can be dropped anywhere here, as the box alone is easy to miss. -->
	<section
		class="relative flex min-w-0 flex-1 flex-col" aria-label="Chat"
		ondragover={(e) => { if (hasFiles(e)) { e.preventDefault(); dragging = true; } }}
		ondragleave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) dragging = false; }}
		ondrop={(e) => { if (!hasFiles(e)) return; e.preventDefault(); dragging = false; attach(e.dataTransfer!.files); }}
	>
		{#if dragging}<div class="pointer-events-none absolute inset-2 z-10 grid place-items-center rounded-2xl border-2 border-dashed border-accent bg-tint/90 font-medium text-accent">Drop files to attach them</div>{/if}
		<header class="flex items-center gap-1 border-b border-line px-2 py-2 md:px-4">
			{#if options}<ModelPicker models={options.models} {recent} bind:open={choosing} value={model} onpick={pick} />{/if}
			{#if options && options.teams.length > 1}<TeamPicker teams={options.teams} value={team} onpick={pay} />{/if}
			<div class="ml-auto flex shrink-0 items-center gap-1">
				{#if used}
					<button class={['flex items-center gap-1.5 rounded-lg px-1.5 py-1.5 text-xs hover:bg-page', full !== null && full >= 80 ? 'text-warn' : 'text-muted']} title={contextHint} aria-label={contextHint} onclick={() => (showContext = true)}>
						{#if full !== null}
							<svg viewBox="0 0 20 20" class="size-4 -rotate-90"><circle cx="10" cy="10" r="7.5" fill="none" stroke="var(--line)" stroke-width="3" /><circle cx="10" cy="10" r="7.5" fill="none" stroke={full >= 80 ? 'var(--warn)' : 'var(--accent)'} stroke-width="3" pathLength="100" stroke-dasharray="{full} 100" /></svg>{percent}
						{:else}{count(used)} tokens{/if}
					</button>
				{/if}
				{#if cost !== null}<span class="px-1.5 text-xs text-muted tabular-nums" title="What this chat has cost, with replies that were replaced">{money(cost)}</span>{/if}
				<button class={['flex items-center gap-1.5 rounded-lg px-2.5 py-1.5', temporary ? 'bg-tint font-medium text-accent' : 'text-muted hover:bg-page hover:text-ink']} aria-pressed={temporary} title={temporary ? 'Leave the temporary chat' : 'Start a chat that is not saved'} onclick={() => start(!temporary)}><Ghost size={16} /><span class="hidden sm:inline">Temporary</span></button>
				<button class="icon-btn lg:hidden" aria-label="Chat history" aria-expanded={showHistory} onclick={() => (showHistory = !showHistory)}><Clock size={18} /></button>
			</div>
		</header>

		<div class="relative min-h-0 flex-1">
			<div class="h-full overflow-y-auto" bind:this={scroller} onscroll={scrolled}>
				<div class="mx-auto max-w-3xl px-4 py-6 text-[0.95rem] leading-relaxed" {@attach follow}>
					{#if problem}<p class="warning">{problem}</p>
					{:else if options && !options.models.length}
						<div class="py-20 text-center"><p class="font-medium">There are no models to chat with yet</p><p class="mt-1 text-muted">{#if data.me.can('services')}<a class="text-accent underline underline-offset-2" href="/providers">Add a provider</a> to get started.{:else}Ask an administrator to give you access to one.{/if}</p></div>
					{:else if !messages.length && !busy}
						<div class="py-[18vh] text-center">
							{#if temporary}
								<Ghost size={28} class="mx-auto mb-3 text-accent" /><h1>Temporary chat</h1>
								<p class="mx-auto mt-2 max-w-md text-muted">It is not saved to your history, and it is gone when you leave this page.{#if options?.logged}{' '}Your organization does keep messages in its request logs.{/if}</p>
							{:else}<h1>What can I help with?</h1>{/if}
						</div>
					{/if}

					{#each messages as m, i (i)}
						{#if m.role === 'user'}
							<div class="group mt-8 flex flex-col items-end first:mt-0">
								{#if m.files?.length}<div class={['mb-1.5 flex max-w-[85%] flex-wrap justify-end gap-2 rounded-xl', editing === i && !m.content && 'outline-2 outline-accent']}><Files files={m.files} /></div>{/if}
								{#if m.content}<p class={['max-w-[85%] rounded-2xl bg-tint px-4 py-2.5 wrap-anywhere whitespace-pre-wrap', editing === i && 'outline-2 outline-accent']}>{m.content}</p>{/if}
								<div class="mt-1 flex opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 pointer-coarse:opacity-100">{#if m.content}<Copy text={m.content} small />{/if}{#if !busy}<button class="icon-btn" aria-label="Edit message" title="Edit" onclick={() => edit(i)}><Pencil size={14} /></button>{/if}</div>
							</div>
						{:else if m.role === 'summary'}
							<details class="my-6 text-sm">
								<summary class="flex cursor-pointer list-none items-center gap-3 text-xs text-muted before:h-px before:flex-1 before:bg-line after:h-px after:flex-1 after:bg-line hover:text-ink [&::-webkit-details-marker]:hidden"><span class="flex items-center gap-1.5"><FoldVertical size={13} />Older messages were summarized</span></summary>
								<div class="panel mt-3 px-4 py-3 wrap-anywhere"><p class="mb-2 text-xs text-muted">The model now gets this in place of them.</p><Markdown text={m.content} /></div>
							</details>
						{:else if m.role === 'assistant'}
							<div class="mt-2 wrap-anywhere">
								{#if m.thinking}<details class="mb-2 text-muted"><summary class="cursor-pointer text-sm">Thinking</summary><p class="mt-1 border-l-2 border-line pl-3 text-sm whitespace-pre-wrap">{m.thinking}</p></details>{/if}
								{#if m.content}<Markdown text={m.content} />{/if}
								{#each m.tool_calls ?? [] as c (c.id)}
									<Call call={c} result={results.get(c.id)} busy={busy || c.id in answers} onanswer={waiting.includes(c) ? (yes, always) => answer(c, yes, always) : undefined} />
								{/each}
								{#if m.error}<p class="warning mt-2" role="alert">{m.error}</p>{/if}
								{#if m.stopped}<p class="mt-2 text-sm text-muted">Stopped</p>{:else if m.cut}<p class="mt-2 text-sm text-muted">Cut off, because the model reached its limit for one reply</p>{/if}
							</div>
							{#if turns.has(i) && !(busy && i > lastUser) && !(waiting.length && i > lastUser)}
								<div class="mt-1.5 flex flex-wrap items-center gap-x-1 text-xs text-muted">
									{#if m.content}<Copy text={m.content} small />{/if}
									{#if i > lastUser && !busy}<button class="icon-btn" aria-label="Try again" title="Try again" onclick={() => ask({ keep: turns.get(i)!.start })}><RefreshCw size={14} /></button>{/if}
									<span class="min-w-0 truncate px-1">{m.model}{#if turns.get(i)!.cost !== null}{' · '}{money(turns.get(i)!.cost!)}{/if}{#if turns.get(i)!.tokens}{' · '}{count(turns.get(i)!.tokens)} tokens{/if}</span>
								</div>
							{/if}
						{/if}
					{/each}

					{#if busy && !waiting.length}
						<div class="mt-2 wrap-anywhere" aria-busy="true">
							{#if live.thinking && !live.text}<p class="mb-2 max-h-24 overflow-hidden border-l-2 border-line pl-3 text-sm whitespace-pre-wrap text-muted">{live.thinking.slice(-400)}</p>{/if}
							{#if live.text}<Markdown text={live.text} />{/if}
							{#if !live.text || live.calling}<p class="mt-2 flex items-center gap-2 text-sm text-muted" role="status"><LoaderCircle size={14} class="animate-spin" />{live.compacting ? 'Summarizing older messages' : live.calling ? 'Using tools' : live.thinking ? 'Thinking' : 'Working'}</p>{/if}
						</div>
					{/if}
				</div>
			</div>
			{#if !stuck}<button class="btn absolute bottom-3 left-1/2 -translate-x-1/2 rounded-full p-2!" aria-label="Go to the end" onclick={() => ((stuck = true), toEnd())}><ArrowDown size={16} /></button>{/if}
		</div>

		<div class="mx-auto w-full max-w-3xl px-3 pb-3 md:px-4 md:pb-5">
			{#if notice}<p class="warning mb-2" role="alert">{notice}</p>{/if}
			{#if full !== null && full >= 80}<p class="mb-2 px-1 text-xs text-warn">This chat takes up {percent} of what the model can read. Older messages are summarized when you go on.</p>{/if}
			<form class="panel focus-within:border-accent" onsubmit={(e) => (e.preventDefault(), send())}>
				{#if editing !== null}<p class="flex items-center justify-between border-b border-line px-4 py-1.5 text-xs text-muted">Sending this replaces what came after it<button type="button" class="icon-btn" aria-label="Cancel editing" onclick={() => ((editing = null), (draft = ''), (files = []))}><X size={14} /></button></p>{/if}
				{#if files.length || reading}
					<div class="flex flex-wrap items-center gap-2.5 px-4 pt-3.5"><Files {files} onremove={(at) => (files = files.filter((_, i) => i !== at))} />{#if reading}<LoaderCircle size={18} class="animate-spin text-muted" aria-label="Reading files" />{/if}</div>
				{/if}
				<textarea bind:this={box} bind:value={draft} onkeydown={key} onpaste={paste} rows="1" class="field-sizing-content block max-h-[35dvh] min-h-11 w-full resize-none bg-transparent px-4 pt-3 pb-1 text-base outline-none placeholder:text-muted md:text-[0.95rem]" placeholder={temporary ? 'Message, without saving it' : 'Message'} aria-label="Message"></textarea>
				<div class="flex items-center justify-between px-2 pb-2">
					<div class="flex min-w-0 items-center gap-1">
						<input bind:this={chooser} type="file" multiple hidden onchange={(e) => { attach(e.currentTarget.files ?? []); e.currentTarget.value = ''; }} />
						<button type="button" class="icon-btn" aria-label="Attach files" title="Attach pictures, PDFs or text files" onclick={() => chooser.click()}><Paperclip size={17} /></button>
						{#if known?.thinking}<ThinkingPicker thinking={known.thinking} bind:effort />{/if}
						{#if options?.servers.length}<ToolPicker servers={options.servers} bind:chosen={servers} onchange={() => localStorage.setItem(SERVERS, JSON.stringify(servers))} />{/if}
					</div>
					{#if busy}<button type="button" class="btn btn-primary rounded-full p-2!" aria-label="Stop" title="Stop" onclick={stop}><Square size={15} fill="currentColor" /></button>
					{:else}<button class="btn btn-primary rounded-full p-2!" disabled={reading > 0 || (!draft.trim() && !files.length)} aria-label="Send" title="Send"><ArrowUp size={16} /></button>{/if}
				</div>
			</form>
		</div>
	</section>

	{#if showContext}
		<Modal title="Context" onclose={() => (showContext = false)}>
			<p>{contextHint}.</p>
			<p class="mt-2 text-muted">Compacting has the model write a summary, which it then gets in place of older messages. It costs one request, and some details are lost. You can still read everything here.{#if known?.context}{' '}It happens by itself at 80%.{/if}</p>
			<div class="mt-5 flex justify-end gap-2">
				<button class="btn" onclick={() => (showContext = false)}>Close</button>
				<button class="btn btn-primary" disabled={busy || waiting.length > 0 || messages.at(-1)?.role === 'summary'} onclick={() => ((showContext = false), ask({ compact: true }))}>Compact now</button>
			</div>
		</Modal>
	{/if}

	{#if showHistory}<button class="absolute inset-0 z-20 bg-black/30 lg:hidden" aria-label="Close chat history" onclick={() => (showHistory = false)}></button>{/if}
	<aside class={['w-72 shrink-0 border-l border-line bg-page', showHistory ? 'absolute inset-y-0 right-0 z-30 shadow-xl lg:static lg:shadow-none' : 'hidden lg:block']} aria-label="Chat history">
		<History
			bind:this={history}
			current={id}
			onnew={() => start()}
			ondeleted={(gone) => {
				if (gone === id) start();
			}}
		/>
	</aside>
</div>
