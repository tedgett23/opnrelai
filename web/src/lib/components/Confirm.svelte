<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	let { title, text, action, onclose, onconfirm }: { title: string; text: string; action: string; onclose: () => void; onconfirm: () => void } = $props();
</script>

<Modal {title} {onclose}>
	<p>{text}</p>
	<div class="mt-5 flex justify-end gap-2"><button class="btn" onclick={onclose}>Cancel</button><button class="btn btn-danger" onclick={onconfirm}>{action}</button></div>
</Modal>
