// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

/** A participant in the two-way guest call, as the server lists them. */
export interface CallParticipant {
	id: string;
	/** Changes each time the participant reconnects. */
	feed: string;
	name: string;
	host: boolean;
	on_air: boolean;
	video: boolean;
}

export interface HostCallView {
	host_joined: boolean;
	talk_to: string | null;
	participants: CallParticipant[];
}

export interface CallTile {
	participant: CallParticipant;
	stream: MediaStream;
}

export function waitForIceGathering(peer: RTCPeerConnection, timeoutMs = 3000): Promise<void> {
	if (peer.iceGatheringState === 'complete') return Promise.resolve();
	return new Promise((resolve) => {
		const finish = () => {
			peer.removeEventListener('icegatheringstatechange', check);
			clearTimeout(timer);
			resolve();
		};
		const check = () => {
			if (peer.iceGatheringState === 'complete') finish();
		};
		const timer = setTimeout(finish, timeoutMs);
		peer.addEventListener('icegatheringstatechange', check);
	});
}

/** POST a gathered offer and apply the SDP answer. Returns the resource URL. */
export async function exchangeSdp(
	pc: RTCPeerConnection,
	url: string,
	headers: Record<string, string> = {}
): Promise<string | null> {
	await pc.setLocalDescription(await pc.createOffer());
	await waitForIceGathering(pc);
	const res = await fetch(url, {
		method: 'POST',
		headers: { 'Content-Type': 'application/sdp', ...headers },
		body: pc.localDescription?.sdp ?? ''
	});
	if (!res.ok) throw new SdpError(res.status, await res.text().catch(() => ''));
	await pc.setRemoteDescription({ type: 'answer', sdp: await res.text() });
	return res.headers.get('Location');
}

export class SdpError extends Error {
	constructor(
		public status: number,
		message: string
	) {
		super(message || `server returned ${status}`);
	}
}

/** Receive one feed (audio and video) over WHEP. */
export async function whepSubscribe(
	url: string,
	iceServers: RTCIceServer[],
	headers: Record<string, string> = {}
): Promise<{ pc: RTCPeerConnection; stream: MediaStream; location: string | null }> {
	const pc = new RTCPeerConnection({ iceServers });
	pc.addTransceiver('audio', { direction: 'recvonly' });
	pc.addTransceiver('video', { direction: 'recvonly' });
	const stream = new MediaStream();
	pc.ontrack = (e) => stream.addTrack(e.track);
	try {
		const location = await exchangeSdp(pc, url, headers);
		return { pc, stream, location };
	} catch (e) {
		pc.close();
		throw e;
	}
}

/** Tell the server a WHEP session is over. Best effort. */
export function whepTeardown(location: string | null, headers: Record<string, string> = {}) {
	if (location) fetch(location, { method: 'DELETE', headers }).catch(() => {});
}

interface Subscription {
	participant: CallParticipant;
	pc: RTCPeerConnection | null;
	stream: MediaStream | null;
	location: string | null;
}

/**
 * Keeps one WHEP subscription per participant in the roster. Call `sync` with
 * each new roster: new participants are subscribed, departed ones closed, and
 * dropped connections are retried on the next sync.
 */
export class CallMesh {
	private subs = new Map<string, Subscription>();
	private closed = false;

	constructor(
		private opts: {
			urlFor: (id: string) => string;
			iceServers: RTCIceServer[];
			headers?: () => Record<string, string>;
			onChange: (tiles: CallTile[]) => void;
		}
	) {}

	sync(roster: CallParticipant[]) {
		if (this.closed) return;
		const feeds = new Set(roster.map((p) => p.feed));
		for (const [feed, sub] of this.subs) {
			if (!feeds.has(feed)) this.drop(feed, sub);
		}
		for (const p of roster) {
			const sub = this.subs.get(p.feed);
			if (sub) {
				sub.participant = p;
			} else {
				this.subscribe(p);
			}
		}
		this.emit();
	}

	close() {
		this.closed = true;
		for (const [feed, sub] of this.subs) this.drop(feed, sub);
		this.emit();
	}

	private subscribe(participant: CallParticipant) {
		const sub: Subscription = { participant, pc: null, stream: null, location: null };
		this.subs.set(participant.feed, sub);
		const headers = this.opts.headers?.() ?? {};
		whepSubscribe(this.opts.urlFor(participant.id), this.opts.iceServers, headers)
			.then(({ pc, stream, location }) => {
				if (this.closed || this.subs.get(participant.feed) !== sub) {
					pc.close();
					whepTeardown(location, headers);
					return;
				}
				sub.pc = pc;
				sub.stream = stream;
				sub.location = location;
				pc.onconnectionstatechange = () => {
					if (pc.connectionState === 'failed' || pc.connectionState === 'closed') {
						if (this.subs.get(participant.feed) === sub) this.drop(participant.feed, sub);
						this.emit();
					}
				};
				this.emit();
			})
			.catch(() => {
				// Not live yet or not allowed; the next sync retries.
				if (this.subs.get(participant.feed) === sub) this.subs.delete(participant.feed);
			});
	}

	private drop(feed: string, sub: Subscription) {
		this.subs.delete(feed);
		sub.pc?.close();
		whepTeardown(sub.location, this.opts.headers?.() ?? {});
	}

	private emit() {
		const tiles: CallTile[] = [];
		for (const sub of this.subs.values()) {
			if (sub.stream) tiles.push({ participant: sub.participant, stream: sub.stream });
		}
		tiles.sort(
			(a, b) =>
				Number(b.participant.host) - Number(a.participant.host) ||
				a.participant.name.localeCompare(b.participant.name)
		);
		this.opts.onChange(tiles);
	}
}
