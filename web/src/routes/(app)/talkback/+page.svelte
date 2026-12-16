<!-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE. -->
<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { api, authHeaders } from '$lib/api';
	import { notify } from '$lib/notify';
	import { CallMesh, exchangeSdp, type CallTile, type HostCallView } from '$lib/call';
	import type { Guest } from '$lib/types';
	import CallTileView from '../../../components/CallTile.svelte';

	let view = $state<HostCallView>({ host_joined: false, talk_to: null, participants: [] });
	let tiles = $state<CallTile[]>([]);
	let guests = $state<Guest[]>([]);
	let joined = $state(false);
	let joining = $state(false);
	let micMuted = $state(false);
	let sendCamera = $state(false);
	let mics = $state<MediaDeviceInfo[]>([]);
	let micId = $state('');
	let copied = $state<string | null>(null);

	let iceServers: RTCIceServer[] = [];
	let pc: RTCPeerConnection | null = null;
	let localStream: MediaStream | null = null;
	let mesh: CallMesh | null = null;
	let timer: ReturnType<typeof setInterval> | null = null;

	const tileByFeed = $derived(new Map(tiles.map((t) => [t.participant.feed, t])));
	const guestsLive = $derived(view.participants.filter((p) => !p.host));

	onMount(async () => {
		try {
			iceServers = (await api.getWebrtcConfig()).ice_servers;
			guests = await api.listGuests();
			const devs = await navigator.mediaDevices.enumerateDevices();
			mics = devs.filter((d) => d.kind === 'audioinput');
		} catch (e) {
			notify.error(e);
		}
		poll();
		timer = setInterval(poll, 2000);
	});

	onDestroy(() => {
		if (timer) clearInterval(timer);
		if (joined) leave();
	});

	async function poll() {
		try {
			view = await api.getCall();
			mesh?.sync(view.participants.filter((p) => !p.host));
			if (view.participants.some((p) => !guests.some((g) => g.id === p.id))) {
				guests = await api.listGuests();
			}
		} catch {
			// Transient; the next poll retries.
		}
	}

	async function join() {
		joining = true;
		try {
			localStream = await navigator.mediaDevices.getUserMedia({
				audio: micId ? { deviceId: { exact: micId } } : true,
				video: sendCamera
			});
			pc = new RTCPeerConnection({ iceServers });
			for (const track of localStream.getTracks()) {
				pc.addTransceiver(track, { direction: 'sendonly', streams: [localStream] });
			}
			await exchangeSdp(pc, '/api/v1/call/host', authHeaders());
			mesh = new CallMesh({
				urlFor: (id) => `/api/v1/call/whep/${id}`,
				iceServers,
				headers: authHeaders,
				onChange: (t) => (tiles = t)
			});
			joined = true;
			micMuted = false;
			await poll();
		} catch (e) {
			stopLocal();
			notify.error(e);
		} finally {
			joining = false;
		}
	}

	function stopLocal() {
		mesh?.close();
		mesh = null;
		tiles = [];
		pc?.close();
		pc = null;
		localStream?.getTracks().forEach((t) => t.stop());
		localStream = null;
	}

	async function leave() {
		stopLocal();
		joined = false;
		try {
			await api.leaveCall();
		} catch {
			// The server drops the session when the peer closes anyway.
		}
	}

	function toggleMic() {
		micMuted = !micMuted;
		localStream?.getAudioTracks().forEach((t) => (t.enabled = !micMuted));
	}

	async function setOnAir(id: string, onAir: boolean) {
		try {
			await api.setGuestOnAir(id, onAir);
			await poll();
		} catch (e) {
			notify.error(e);
		}
	}

	async function talkTo(id: string | null) {
		try {
			await api.setTalkTo(id);
			await poll();
		} catch (e) {
			notify.error(e);
		}
	}

	function feedLink(id: string): string | null {
		const g = guests.find((g) => g.id === id);
		return g ? `${location.origin}/feed/${g.feed_token}` : null;
	}

	async function copyFeed(id: string) {
		const link = feedLink(id);
		if (!link) return;
		await navigator.clipboard.writeText(link);
		copied = id;
		setTimeout(() => (copied = null), 1500);
	}
</script>

<div class="mx-auto max-w-5xl space-y-4">
	<section class="panel">
		<div class="panel__head">▮ Talkback</div>
		<div class="panel__body space-y-3">
			<p class="text-[12px] text-amber-muted">
				Join to see and hear your guests and talk to them. Nothing here reaches program, recordings or
				destinations. Guests in the green room hear only you, and their audio is muted everywhere
				else. Use headphones.
			</p>
			{#if !joined}
				<form
					class="flex flex-col gap-2 sm:flex-row sm:items-end"
					onsubmit={(e) => {
						e.preventDefault();
						join();
					}}
				>
					<label class="flex-1">
						<span class="field-label">Microphone</span>
						<select class="input" bind:value={micId}>
							<option value="">Default</option>
							{#each mics as m, i}
								<option value={m.deviceId}>{m.label || `Microphone ${i + 1}`}</option>
							{/each}
						</select>
					</label>
					<label class="flex items-center gap-2 text-sm">
						<input type="checkbox" bind:checked={sendCamera} /> Send my camera
					</label>
					<button type="submit" class="btn btn--go" disabled={joining}>
						{joining ? 'Joining…' : '● Join talkback'}
					</button>
				</form>
			{:else}
				<div class="flex flex-wrap items-center gap-2">
					<button class="btn" class:btn--danger={micMuted} onclick={toggleMic}>
						Mic: {micMuted ? 'Muted' : 'Live'}
					</button>
					<span class="field-label mb-0">Talk to</span>
					<button class="btn" class:btn--go={view.talk_to === null} onclick={() => talkTo(null)}>
						Everyone
					</button>
					{#each guestsLive as p (p.id)}
						<button class="btn" class:btn--go={view.talk_to === p.id} onclick={() => talkTo(p.id)}>
							{p.name}
						</button>
					{/each}
					<button class="btn btn--danger ml-auto" onclick={leave}>Leave</button>
				</div>
			{/if}
		</div>
	</section>

	<section class="panel">
		<div class="panel__head">▮ Guests in the call</div>
		<div class="panel__body">
			{#if guestsLive.length === 0}
				<p class="text-sm text-amber-muted">
					No guests connected. Send them their link from <a class="underline" href="/guests">Guests</a>.
				</p>
			{:else}
				<div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
					{#each guestsLive as p (p.feed)}
						{@const tile = tileByFeed.get(p.feed)}
						<div class="space-y-2">
							{#if tile}
								<CallTileView participant={p} stream={tile.stream} />
							{:else}
								<div
									class="flex w-full items-center justify-center rounded-md border border-border bg-black text-sm text-amber-muted"
									style="aspect-ratio: 16 / 9"
								>
									{p.name}{joined ? ' · connecting…' : ''}
								</div>
							{/if}
							<div class="flex flex-wrap gap-2">
								<button class="btn" class:btn--go={p.on_air} onclick={() => setOnAir(p.id, true)}>
									On stage
								</button>
								<button class="btn" class:btn--go={!p.on_air} onclick={() => setOnAir(p.id, false)}>
									Green room
								</button>
								{#if feedLink(p.id)}
									<button class="btn btn--ghost ml-auto" onclick={() => copyFeed(p.id)}>
										{copied === p.id ? '✓ Copied' : 'OBS link'}
									</button>
								{/if}
							</div>
						</div>
					{/each}
				</div>
			{/if}
		</div>
	</section>
</div>
