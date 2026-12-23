<script lang="ts">
	import Copy from '#lib/components/Copy.svelte';
	import Modal from '#lib/components/Modal.svelte';
	let { token, email, onclose }: { token: string; email: string; onclose: () => void } = $props();
	const link = $derived(`${location.origin}/invite/${token}`);
</script>

<Modal title="Send this link to {email}" {onclose}>
	<p class="mb-3">They choose a password with it. It works once, for 7 days, and is not shown again. Whoever opens it gets into this account, so send it privately.</p>
	<code class="block rounded-md bg-page p-3 text-xs break-all select-all">{link}</code>
	<div class="mt-5 flex justify-end gap-2"><Copy text={link} label="Copy link" /><button class="btn btn-primary" onclick={onclose}>Done</button></div>
</Modal>
