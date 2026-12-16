<!-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { CallParticipant } from '$lib/call';

	let {
		participant,
		stream,
		children
	}: {
		participant: CallParticipant;
		stream: MediaStream;
		children?: Snippet;
	} = $props();

	let videoEl = $state<HTMLVideoElement | null>(null);

	$effect(() => {
		if (!videoEl) return;
		videoEl.srcObject = stream;
		videoEl.play().catch(() => {});
	});
</script>

<div class="space-y-1">
	<div
		class="scanlines-well relative w-full overflow-hidden rounded-md border border-border bg-black"
		style="aspect-ratio: 16 / 9"
	>
		<!-- svelte-ignore a11y_media_has_caption -->
		<video bind:this={videoEl} class="h-full w-full" autoplay playsinline></video>
		{#if !participant.video}
			<div class="absolute inset-0 flex items-center justify-center text-sm text-amber-muted">
				{participant.name}
			</div>
		{/if}
		{#if participant.video}
			<span class="absolute bottom-1 left-1 rounded bg-black/70 px-1.5 text-[12px] text-amber-bright">
				{participant.name}
			</span>
		{/if}
		{#if !participant.on_air}
			<span class="pill pill--idle absolute right-1 top-1">green room</span>
		{/if}
	</div>
	{@render children?.()}
</div>
