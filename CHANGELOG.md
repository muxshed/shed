<!-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE. -->

# Changelog

All notable changes to the Muxshed open-source core are documented here.
This project adheres to [Semantic Versioning](https://semver.org/).

## [1.9.0] — 2026-12-16

### Added
- Two-way guests (#48). Guests see and hear the host and each other, with mix-minus.
  Media is forwarded without re-encoding. The new Talkback page lets the host join from
  the browser, talk to one guest privately, and move guests between the stage and a
  green room. A guest in the green room hears only the host and is silent in program
  and on their OBS feed.
- Per-guest OBS feed: a browser-source link (`/feed/<token>`) and a WHEP endpoint for each
  guest, with the guest's audio on its own OBS mixer channel (#48).
- A STUN URL field under Guests → Connectivity.
- Guest green room: device controls, mic meter and local background blur (#25).
- `channel_output` WS event and a `stalled` flag on the public channel info. The studio
  toasts when the public output stalls or recovers, and the watch page shows
  "Reconnecting" instead of OFFLINE while on air (#44).

### Fixed
- Saving Guests → Connectivity no longer adds Google's public STUN server (#48).
- Channel HLS output stalled permanently when the program source ended. A watchdog now
  restarts ffmpeg on exit or when no segments are written (#41, #44).
- Media player ffmpeg processes are reaped when playback ends (#44).
- RTMP server handshake sequence (#32).
- Channel HLS startup, scene programme audio and the Program monitor (#27).
- Copying source connection URLs on local-network HTTP dashboards (#38).
- Docker builds now include `Cargo.lock` (#30).

### Changed
- Dependency updates: rustls 0.23.46, vite 8.3.5 and other npm packages (#24, #36, #45).

## [1.0.0] — first public release

The first open-source release of Muxshed — a self-hosted live production studio.

### Added
- **Public Channel + watch page.** A self-hosted, publicly-watchable HLS rendition of
  the program output at an unlisted `/watch/<token>` link, with optional viewer password
  and custom branding (title, logo, accent colour). Configured from its own **Channel**
  section. Produced by an ffmpeg subprocess (`crates/api/src/channel_hls.rs`); starts
  automatically on go-live when enabled.
- **Toast notifications.** All operator-facing errors now surface as toasts
  (`svelte-sonner`) instead of inline text, via a central `notify` helper.
- **Reduce-effects toggle.** Disables scanlines/glow/pulse; also honours
  `prefers-reduced-motion`.

### Changed
- **Complete UI redesign — "Amber Rack".** A retro broadcast control-surface aesthetic:
  amber-on-near-black, monospace + 7-segment LED readouts, labelled rack panels, segmented
  meters, motion-safe CRT scanlines. Dark-only. See `DESIGN.md`.
- **Go Live no longer requires an external destination.** The program can always be
  broadcast to the public Channel watch page, so going live with zero RTMP/SRT
  destinations is valid.
- Fonts (JetBrains Mono, DSEG7) are now **bundled locally** — the UI works fully offline,
  no CDN dependency.

### Fixed
- Studio multi-source grid used a runtime Tailwind class (`grid-cols-${n}`) that the
  Tailwind v4 compiler never generated; replaced with an inline grid template.

### Notes
- **Media engine is ffmpeg**, not GStreamer. The GStreamer pipeline was never compiled
  into any build; the dead `set_channel`/`hlssink2` path has been removed. RTMP fan-out
  is forwarded by the Rust relay; HLS for the watch page is the only transcoded output.
