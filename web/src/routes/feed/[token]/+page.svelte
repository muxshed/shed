<!-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE. -->
<!--
	One guest's camera and mic, full frame, for an OBS Browser source. Tick
	"Control audio via OBS" so the guest gets their own mixer channel. Reconnects
	on its own when the guest leaves and comes back.
-->
<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { page } from '$app/state';
	import { whepSubscribe, whepTeardown } from '$lib/call';

	const token = $derived(page.params.token);

	let videoEl = $state<HTMLVideoElement | null>(null);
	let status = $state<'loading' | 'invalid' | 'waiting' | 'live'>('loading');
	let name = $state('');
	let needsClick = $state(false);

	let iceServers: RTCIceServer[] = [];
	let pc: RTCPeerConnection | null = null;
	let location: string | null = null;
	let retry: ReturnType<typeof setTimeout> | null = null;
	let destroyed = false;

	onMount(async () => {
		const res = await fetch(`/api/v1/feed/${token}`).catch(() => null);
		if (!res?.ok) {
			status = 'invalid';
			return;
		}
		const info = await res.json();
		name = info.name ?? '';
		iceServers = info.ice_servers ?? [];
		connect();
	});

	onDestroy(() => {
		destroyed = true;
		if (retry) clearTimeout(retry);
		close();
	});

	function close() {
		pc?.close();
		pc = null;
		whepTeardown(location);
		location = null;
	}

	function scheduleRetry() {
		close();
		if (destroyed) return;
		status = 'waiting';
		retry = setTimeout(connect, 2000);
	}

	async function connect() {
		try {
			const sub = await whepSubscribe(`/api/v1/feed/${token}/whep`, iceServers);
			if (destroyed) {
				sub.pc.close();
				whepTeardown(sub.location);
				return;
			}
			pc = sub.pc;
			location = sub.location;
			pc.onconnectionstatechange = () => {
				const s = pc?.connectionState;
				if (s === 'connected') status = 'live';
				else if (s === 'failed' || s === 'closed' || s === 'disconnected') scheduleRetry();
			};
			if (videoEl) {
				videoEl.srcObject = sub.stream;
				videoEl.muted = false;
				videoEl.play().catch(() => {
					// A normal browser may block sound until a click; OBS does not.
					if (videoEl) videoEl.muted = true;
					needsClick = true;
					videoEl?.play().catch(() => {});
				});
			}
		} catch {
			scheduleRetry();
		}
	}

	function unmute() {
		if (!videoEl) return;
		videoEl.muted = false;
		videoEl.play().catch(() => {});
		needsClick = false;
	}
</script>

<svelte:head>
	<title>{name ? `${name} — feed` : 'Guest feed'}</title>
</svelte:head>

<!-- svelte-ignore a11y_media_has_caption -->
<video bind:this={videoEl} class="fixed inset-0 h-full w-full bg-black object-contain" autoplay playsinline
></video>

{#if status === 'invalid'}
	<p class="fixed inset-0 flex items-center justify-center text-sm text-amber-muted">
		This feed link is invalid.
	</p>
{/if}
{#if needsClick}
	<button class="btn fixed bottom-4 left-1/2 -translate-x-1/2" onclick={unmute}>Click for sound</button>
{/if}
