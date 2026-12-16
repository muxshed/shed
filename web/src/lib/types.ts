// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

export interface Instance {
	id: string;
	name: string;
	url: string;
	api_key: string;
	created_at: string;
}

export type SourceKind =
	| { type: 'rtmp'; stream_key: string }
	| { type: 'srt'; port: number; passphrase?: string }
	| { type: 'browser'; url: string }
	| { type: 'web_rtc'; token: string }
	| { type: 'test_pattern' }
	| { type: 'media_file'; asset_id: string; file_path: string; loop_mode: string };

export type SourceState = 'disconnected' | 'connecting' | 'live' | { error: string };

export interface Source {
	id: string;
	name: string;
	kind: SourceKind;
	state: SourceState;
}

export type DestinationKind =
	| { type: 'rtmp'; url: string; stream_key: string }
	| { type: 'rtmps'; url: string; stream_key: string }
	| { type: 'srt'; url: string }
	| { type: 'recording'; path: string };

export interface Destination {
	id: string;
	name: string;
	kind: DestinationKind;
	enabled: boolean;
}

export type PipelineState =
	| { state: 'idle' }
	| { state: 'starting' }
	| { state: 'live'; started_at: string; active_scene: string }
	| { state: 'stopping' }
	| { state: 'error'; message: string };

export interface ApiKey {
	id: string;
	name: string;
	scopes: string[];
	created_at: string;
	last_used_at?: string;
}

export type LayerFit = 'fill' | 'contain' | 'cover';

export interface Layer {
	id: string;
	source_id: string;
	position: { x: number; y: number };
	size: { width: number; height: number };
	z_index: number;
	opacity: number;
	fit: LayerFit;
}

export interface Scene {
	id: string;
	name: string;
	layers: Layer[];
}

export type EndBehavior = 'stop' | 'loop' | 'standby';
export type ScheduleItemKind = 'vod' | 'scene' | 'source';
export type Trigger = { kind: 'once'; at: string } | { kind: 'cron'; expr: string };

export interface ScheduleItem { id: string; position: number; kind: ScheduleItemKind; ref_id: string; }
export interface Schedule {
	id: string; name: string; enabled: boolean; trigger: Trigger;
	destination_ids: string[]; standby_asset_id: string | null;
	end_behavior: EndBehavior; until_at: string | null;
	items: ScheduleItem[]; next_run_at: string | null;
}

export interface User {
	id: string;
	username: string;
	role: 'admin' | 'write' | 'read';
	created_at: string;
}

export interface RecordingState {
	recording: boolean;
	path?: string;
	started_at?: string;
}

export type OverlayKind = { type: 'image'; asset_id: string } | { type: 'text'; content: string };

export interface Overlay {
	id: string;
	name: string;
	kind: OverlayKind;
	visible: boolean;
}

export interface BroadcastConfig {
	source_id: string | null;
	scene_id: string | null;
	start_stinger_id: string | null;
	destination_ids: string[];
	auto_record: boolean;
}

export interface AudioChannelState {
	source_id: string;
	muted: boolean;
	volume: number;
}

export interface AudioRouting {
	active_audio_source: string | null;
	channels: AudioChannelState[];
	audio_follows_video: boolean;
}

export interface Asset {
	id: string;
	name: string;
	asset_type: 'image' | 'video' | 'stinger';
	file_path: string;
	file_size: number;
	mime_type: string;
	folder_id: string | null;
	loop_mode: 'one_shot' | 'loop';
	duration_ms: number;
	start_ms: number;
	opaque_ms: number;
	clear_ms: number;
	end_ms: number;
	audio_behaviour: string;
	has_thumbnail: boolean;
	metadata: {
		duration_ms?: number;
		width?: number;
		height?: number;
		codec?: string;
		fps?: number;
		audio_codec?: string;
		bitrate_kbps?: number;
	};
	created_at: string;
}

export interface AssetFolder {
	id: string;
	name: string;
	parent_id: string | null;
	color: string;
	created_at: string;
}

export interface OutputConfig {
	video_bitrate_kbps: number;
	audio_bitrate_kbps: number;
	width: number;
	height: number;
	fps: number;
}

export interface FailoverConfig {
	enabled: boolean;
	fallback_source_id: string | null;
	offline_grace_ms: number;
	recovery_grace_ms: number;
}

export interface IceServer {
	urls: string[];
	username?: string;
	credential?: string;
}

export interface WebrtcConfig {
	ice_servers: IceServer[];
}

export interface OutputStats {
	bytes_sent: number;
	duration_secs: number;
	source_bitrate_kbps: number;
	output_bitrate_kbps: number;
	dropped_frames: number;
	source_width?: number;
	source_height?: number;
	source_fps?: number;
	source_encoder?: string;
}

export type StingerAudio = 'silent' | { duck: number } | 'overlay' | 'replace';

export interface StingerConfig {
	id: string;
	name: string;
	file_path: string;
	duration_ms: number;
	start_ms: number;
	opaque_ms: number;
	clear_ms: number;
	end_ms: number;
	audio_behaviour: StingerAudio;
	thumbnail_path: string;
}


export interface Guest {
	id: string;
	name: string;
	token: string;
	feed_token: string;
	status: string;
	created_at: string;
}

export interface ChannelConfig {
	enabled: boolean;
	token: string;
	title: string;
	logo_url: string | null;
	accent: string | null;
	password_protected: boolean;
	watch_path: string;
}

export interface ChannelInfo {
	title: string;
	logo_url: string | null;
	accent: string | null;
	live: boolean;
	stalled: boolean;
	requires_password: boolean;
}

export type WsEvent =
	| { type: 'pipeline_state'; payload: PipelineState }
	| { type: 'source_state'; payload: { id: string; state: SourceState } }
	| { type: 'destination_state'; payload: { id: string; state: string } }
	| { type: 'scene_changed'; payload: { scene_id: string; method: string } }
	| { type: 'recording_state'; payload: { recording: boolean; path?: string } }
	| { type: 'transition_started'; payload: { stinger_id: string; target_scene_id: string } }
	| { type: 'transition_complete'; payload: { scene_id: string } }
	| {
			type: 'failover_state';
			payload: { active: boolean; fallback_source_id: string | null; intent_source_id: string | null };
	  }
	| { type: 'channel_output'; payload: { stalled: boolean } }
	| { type: 'schedule_started'; payload: { id: string } }
	| { type: 'schedule_ended'; payload: { id: string } }
	| { type: 'schedule_skipped'; payload: { id: string; reason: string } }
	| { type: 'error'; payload: { message: string; code: string } };
