<script lang="ts">
	import { api, message, type ChatRef } from '#lib/api.ts';
	import Confirm from '#lib/components/Confirm.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { Pencil, Search, SquarePen, Trash2 } from '@lucide/svelte';
	let { current, onnew, ondeleted }: { current: string | null; onnew: () => void; ondeleted: (id: string) => void } = $props();

	let chats = $state<ChatRef[]>([]), more = $state(false), ready = $state(false), search = $state(''), error = $state('');
	let renaming = $state<{ id: string; title: string } | null>(null), deleting = $state<ChatRef | null>(null);
	let latest = 0;

	export async function refresh(older = false) {
		const turn = ++latest;
		const before = older ? `&before=${encodeURIComponent(chats.at(-1)!.updated_at)}` : '';
		try {
			const page = await api<{ chats: ChatRef[]; more: boolean }>(`/chats?q=${encodeURIComponent(search)}${before}`);
			// A slower answer to an earlier search must not win.
			if (turn !== latest) return;
			chats = older ? [...chats, ...page.chats] : page.chats;
			more = page.more;
			error = '';
		} catch (e) {
			error = message(e);
		}
		ready = true;
	}
	refresh();

	let typing: ReturnType<typeof setTimeout>;
	function type() {
		clearTimeout(typing);
		typing = setTimeout(() => refresh(), 200);
	}

	const groups = $derived.by(() => {
		const today = new Date().setHours(0, 0, 0, 0), DAY = 86_400_000;
		const name = (iso: string) => {
			const t = new Date(iso).getTime();
			if (t >= today) return 'Today';
			if (t >= today - DAY) return 'Yesterday';
			if (t >= today - 7 * DAY) return 'Last 7 days';
			return new Date(iso).toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
		};
		const out = new Map<string, ChatRef[]>();
		for (const c of chats) out.set(name(c.updated_at), [...(out.get(name(c.updated_at)) ?? []), c]);
		return [...out];
	});

	async function rename(e: SubmitEvent) {
		e.preventDefault();
		const { id, title } = renaming!;
		try {
			await api(`/chats/${id}`, 'PATCH', { title });
			renaming = null;
			await refresh();
		} catch (e) {
			renaming = null;
			error = message(e);
		}
	}
	async function remove() {
		const { id } = deleting!;
		deleting = null;
		try {
			await api(`/chats/${id}`, 'DELETE');
			ondeleted(id);
			await refresh();
		} catch (e) {
			error = message(e);
		}
	}
</script>

<div class="flex h-full flex-col">
	<div class="space-y-2 p-3">
		<button class="btn w-full" onclick={onnew}><SquarePen size={15} />New chat</button>
		<label class="relative block"><Search size={14} class="absolute top-1/2 left-3 -translate-y-1/2 text-muted" /><input class="field py-1.5 pl-8" type="search" placeholder="Search chats" aria-label="Search chats" bind:value={search} oninput={type} /></label>
	</div>
	<nav class="min-h-0 flex-1 overflow-y-auto px-2 pb-3" aria-label="Chat history">
		{#if error}<p class="warning m-1 text-xs" role="status">{error}</p>{/if}
		{#each groups as [title, list] (title)}
			<p class="px-2.5 pt-3 pb-1 text-xs font-medium text-muted">{title}</p>
			{#each list as c (c.id)}
				<div class={['group flex items-center rounded-lg', c.id === current ? 'bg-tint' : 'hover:bg-panel']}>
					<a href="/chat/{c.id}" class={['min-w-0 flex-1 truncate px-2.5 py-1.5', c.id === current && 'font-medium text-accent']} aria-current={c.id === current ? 'page' : undefined} title={c.title}>{c.title}</a>
					<span class={['shrink-0 pr-1 group-focus-within:flex group-hover:flex', c.id === current ? 'flex' : 'hidden']}>
						<button class="icon-btn p-1!" aria-label="Rename {c.title}" title="Rename" onclick={() => (renaming = { id: c.id, title: c.title })}><Pencil size={13} /></button>
						<button class="icon-btn p-1!" aria-label="Delete {c.title}" title="Delete" onclick={() => (deleting = c)}><Trash2 size={13} /></button>
					</span>
				</div>
			{/each}
		{:else}{#if ready && !error}<p class="px-2.5 py-3 text-muted">{search ? 'No chats found' : 'Your chats will show up here'}</p>{/if}{/each}
		{#if more}<button class="btn mt-2 w-full" onclick={() => refresh(true)}>Show older</button>{/if}
	</nav>
</div>

{#if renaming}
	<Modal title="Rename chat" onclose={() => (renaming = null)}>
		<form onsubmit={rename}>
			<input class="field" aria-label="Name" required maxlength="80" bind:value={renaming.title} />
			<div class="mt-5 flex justify-end gap-2"><button type="button" class="btn" onclick={() => (renaming = null)}>Cancel</button><button class="btn btn-primary">Save</button></div>
		</form>
	</Modal>
{/if}
{#if deleting}<Confirm title="Delete chat" text="“{deleting.title}” will be gone for good." action="Delete" onclose={() => (deleting = null)} onconfirm={remove} />{/if}
