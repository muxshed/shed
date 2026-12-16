<!-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api';
	import { notify } from '$lib/notify';
	import type { Guest, IceServer } from '$lib/types';

	let guests = $state<Guest[]>([]);
	let name = $state('');
	let creating = $state(false);
	let copied = $state<string | null>(null);

	// STUN / TURN connectivity
	let stunUrl = $state('');
	let turnUrl = $state('');
	let turnUser = $state('');
	let turnCred = $state('');
	let savingTurn = $state(false);

	onMount(() => {
		load();
		loadTurn();
	});

	async function load() {
		try {
			guests = await api.listGuests();
		} catch (e) {
			notify.error(e);
		}
	}

	async function loadTurn() {
		try {
			const cfg = await api.getWebrtcConfig();
			const stun = cfg.ice_servers.find((s) => (s.urls[0] ?? '').startsWith('stun'));
			stunUrl = stun?.urls[0] ?? '';
			const turn = cfg.ice_servers.find((s) => (s.urls[0] ?? '').startsWith('turn'));
			if (turn) {
				turnUrl = turn.urls[0] ?? '';
				turnUser = turn.username ?? '';
				turnCred = turn.credential ?? '';
			}
		} catch (e) {
			notify.error(e);
		}
	}

	async function saveTurn(e: Event) {
		e.preventDefault();
		savingTurn = true;
		try {
			const ice: IceServer[] = [];
			if (stunUrl.trim()) ice.push({ urls: [stunUrl.trim()] });
			if (turnUrl.trim()) {
				ice.push({
					urls: [turnUrl.trim()],
					username: turnUser.trim() || undefined,
					credential: turnCred.trim() || undefined
				});
			}
			await api.setWebrtcConfig({ ice_servers: ice });
			notify.success('Connectivity saved');
		} catch (e) {
			notify.error(e);
		} finally {
			savingTurn = false;
		}
	}

	async function invite(e: Event) {
		e.preventDefault();
		if (!name.trim() || creating) return;
		creating = true;
		try {
			await api.inviteGuest(name.trim());
			name = '';
			notify.success('Guest invited');
			await load();
		} catch (e) {
			notify.error(e);
		} finally {
			creating = false;
		}
	}

	async function remove(id: string) {
		try {
			await api.deleteGuest(id);
			await load();
		} catch (e) {
			notify.error(e);
		}
	}

	function linkFor(token: string): string {
		return `${location.origin}/guest/${token}`;
	}

	function feedFor(feedToken: string): string {
		return `${location.origin}/feed/${feedToken}`;
	}

	async function copy(link: string) {
		await navigator.clipboard.writeText(link);
		copied = link;
		setTimeout(() => (copied = null), 1500);
	}
</script>

<div class="mx-auto max-w-4xl space-y-4">
	<section class="panel">
		<div class="panel__head">▮ Invite a guest</div>
		<div class="panel__body">
			<form onsubmit={invite} class="flex flex-col gap-2 sm:flex-row sm:items-end">
				<div class="flex-1">
					<label class="field-label" for="guest-name">Guest name</label>
					<input id="guest-name" class="input" bind:value={name} placeholder="e.g. Jordan" />
				</div>
				<button type="submit" disabled={creating || !name.trim()} class="btn">+ Invite</button>
			</form>
			<p class="mt-3 text-[12px] text-amber-muted">
				Send the generated link to your guest. They open it, allow camera/mic, and join the studio.
				Talk to them from <a class="underline" href="/talkback">Talkback</a>. To use a guest in OBS,
				add their OBS link as a Browser source and tick "Control audio via OBS".
			</p>
		</div>
	</section>

	<section class="panel">
		<div class="panel__head">▮ Guests</div>
		<div class="panel__body space-y-2">
			{#if guests.length === 0}
				<p class="text-sm text-amber-muted">No guests yet. Invite one above.</p>
			{:else}
				{#each guests as g (g.id)}
					<div class="row flex-col items-stretch gap-2 sm:flex-row sm:items-center">
						<div class="flex items-center gap-3">
							<span class="text-amber-bright">{g.name}</span>
							<span class="pill {g.status === 'connected' ? 'pill--live' : 'pill--idle'}"
								>{g.status === 'connected' ? '● live' : '○ ' + g.status}</span
							>
						</div>
						<input class="input flex-1 sm:mx-3" readonly value={linkFor(g.token)} />
						<div class="flex gap-2">
							<button class="btn btn--ghost" onclick={() => copy(linkFor(g.token))}
								>{copied === linkFor(g.token) ? '✓ Copied' : 'Copy link'}</button
							>
							<button
								class="btn btn--ghost"
								title="Browser source for OBS: this guest's camera and mic"
								onclick={() => copy(feedFor(g.feed_token))}
								>{copied === feedFor(g.feed_token) ? '✓ Copied' : 'OBS link'}</button
							>
							<button class="btn btn--danger" onclick={() => remove(g.id)}>Delete</button>
						</div>
					</div>
				{/each}
			{/if}
		</div>
	</section>

	<section class="panel">
		<div class="panel__head">▮ Connectivity (STUN / TURN)</div>
		<div class="panel__body">
			<p class="mb-3 text-[12px] text-amber-muted">
				Guests on the same network as Muxshed need neither. Guests elsewhere need STUN, and those
				behind strict NAT also need TURN. Point both at your own
				<span class="text-amber-dim">coturn</span> server. Only the servers listed here are used.
			</p>
			<form onsubmit={saveTurn} class="space-y-3">
				<div>
					<label class="field-label" for="stun-url">STUN URL</label>
					<input
						id="stun-url"
						class="input"
						bind:value={stunUrl}
						placeholder="stun:turn.example.com:3478"
					/>
				</div>
				<div>
					<label class="field-label" for="turn-url">TURN URL</label>
					<input
						id="turn-url"
						class="input"
						bind:value={turnUrl}
						placeholder="turn:turn.example.com:3478"
					/>
				</div>
				<div class="grid gap-3 sm:grid-cols-2">
					<div>
						<label class="field-label" for="turn-user">Username</label>
						<input id="turn-user" class="input" bind:value={turnUser} autocomplete="off" />
					</div>
					<div>
						<label class="field-label" for="turn-cred">Credential</label>
						<input
							id="turn-cred"
							class="input"
							type="password"
							bind:value={turnCred}
							autocomplete="off"
						/>
					</div>
				</div>
				<button type="submit" disabled={savingTurn} class="btn">Save connectivity</button>
			</form>
		</div>
	</section>
</div>
