<img src=".github/images/logo.svg" alt="Muxshed" width="300" />

Self-hosted multistream studio. Ingest from any source (OBS, hardware encoders, mobile, browser) over RTMP, SRT, or WebRTC (WHIP). Switch between inputs live in a browser-based production switcher. Fan-out to every platform at once: YouTube, Twitch, Kick, Facebook, or any custom RTMP/RTMPS endpoint.

One stream in, or many. Every destination, simultaneously. No cloud middleman, no per-channel fees, no limits.

The open source, self-hosted alternative to Restream, StreamYard, and vMix.

**[Join the community on Discord →](https://discord.gg/HUKr8r7TC5)**

<img src=".github/images/studio_screenshot.png" alt="Muxshed Studio" width="400" />

## Inspiration

This started years ago as a passion project to understand the complexities of muxing live video automatically. It was recently brought back to life earlier 2026 using Rust for a lot of the application compontents. 

## Features

- RTMP, SRT, and WHIP (WebRTC) ingest from OBS, hardware encoders, or any streaming software
- Fan-out to YouTube, Twitch, Kick, and any custom RTMP/RTMPS endpoint
- **Program failover.** When your source goes offline (e.g. an IRL stream drops), the
  program automatically switches to a fallback source (a "be right back" image/video or a
  backup ingress) so your destinations stay connected, then switches back when it returns
- **Public watch page.** Broadcast to your own self-hosted, unlisted `/watch/<token>`
  page with optional viewer password and custom branding (no external destination required)
- **Scheduled broadcasts.** Upload videos and have them go to air on their own, at a set
  time or on a repeating schedule: a single premiere, a playlist, or a looping 24/7 channel
- Scene management with a multi-layer compositor and per-layer fit (fill / contain / cover)
- **Browser and media sources.** Add a live web page, or an image/video from the library,
  as a scene layer
- Audio mixer with per-source levels, mute, and audio-follows-video routing
- Media library for images, video, and overlays
- Stinger transitions with frame-accurate marker editing
- Image overlays
- Local recording
- **Two-way WebRTC guests.** Guests join by link and see and hear the host and each other,
  with mix-minus, a green room, and a per-guest feed for OBS
- API key authentication
- Real-time WebSocket state feed
- Stream Deck and Bitfocus Companion control

## WHIP (WebRTC) Ingest

WHIP ingest lets encoders like OBS 30 and later, hardware encoders, or a browser publish
directly over WebRTC. Create a WHIP source, then paste its URL and bearer token into your
encoder's WHIP settings. Video is accepted as H.264 or VP8 and audio as Opus.

## Two-way Guests

Invite a guest under **Guests** and send them their link. Once they join they see and hear
the host and the other guests, but never themselves (mix-minus). Use headphones.

- **Talkback.** Open **Talkback** and join to talk to your guests from the browser, with
  your mic and optionally your camera. Pick **Talk to** to speak to one guest privately.
  Talkback never reaches program, recordings or destinations.
- **Green room.** A guest in the green room sees and hears only the host. Their audio is
  silent in program and in their OBS feed until you put them back on stage.
- **OBS.** Each guest has an **OBS link**. Add it as a Browser source and tick "Control audio
  via OBS" to get that guest's video and their own audio channel in the OBS mixer. The same
  guest is also a WHEP endpoint at `/api/v1/feed/<feed-token>/whep`.
- **Self-hosted.** Media is forwarded by Muxshed itself, without re-encoding. Set your own
  STUN and TURN (for example the bundled coturn, `docker compose --profile turn up`) under
  **Guests → Connectivity**. Only the servers listed there are used.

Guests also appear as sources in the Muxshed switcher.

## Public Watch Page

Every instance can broadcast its program output to a self-hosted, publicly-watchable page,
no YouTube or Twitch required. Open the **Channel** section, set a title/logo/accent colour,
optionally add a viewer password, and share the unlisted link (`/watch/<token>`).

- Streams over HLS, produced by ffmpeg, and starts automatically when you go live.
- The watch page has a built-in player (play/pause, mute, fullscreen, plus restart and a
  seek bar for on-demand playback) and shows an `ON AIR` / `OFFLINE` state. It auto-starts
  when the broadcast begins, with no refresh needed.
- The link is unlisted; add a password to restrict it further. Regenerate the link any
  time to revoke access.

## Scheduled Broadcasts

Upload videos to the library and have them go to air on their own, with no operator at the desk.
Open the **Schedules** section and build a schedule from one or more videos.

- Fire once at a set date and time, or repeat on a cron schedule. Times are evaluated in a
  timezone you pick for the instance (set it under Settings), so DST is handled correctly.
- Add several videos to a playlist and they play back-to-back as one continuous stream,
  scaled onto a common canvas so mixed resolutions join cleanly.
- Pick what happens when the playlist ends: stop, hold on a standby card, or loop the whole
  playlist as an always-on 24/7 channel.
- A scheduled broadcast airs to the destinations you choose (or every enabled destination)
  and your public watch page, exactly like a manual go-live. Edit or air a schedule on
  demand from the same screen.

## Stream Deck & Bitfocus Companion

Control Muxshed from hardware. Both connect to your instance over its API (host + API key)
and react to live state. Create an API key under **Settings → API Keys**, then enter your
instance host and the key in the plugin/module configuration.

- **[Elgato Stream Deck plugin](https://github.com/muxshed/streamdeck-plugin)** for one-press
  Go Live, End Stream, and Record toggle.
- **[Bitfocus Companion module](https://github.com/muxshed/companion-module-muxshed)** to go
  live, cut scenes/sources, show/hide overlays, and record, with on-air/recording
  feedback, live variables, and ready-made presets.

## Architecture

```
crates/
  api/         Axum REST + WebSocket API server; RTMP ingest/relay + ffmpeg egress/HLS
  processor/   PipelineController trait (state) + stub controller
  common/      Shared types, config, errors
web/           SvelteKit frontend (TypeScript, Tailwind)
docker/        Dockerfile, compose files, Unraid template
migrations/    SQLite migrations
```

Media is handled by a custom Rust RTMP/FLV relay (`crates/api/src/rtmp/`, `egress.rs`)
plus **ffmpeg** subprocesses for transcoding and HLS. RTMP fan-out is forwarded (not
re-encoded); the public watch page is the one transcoded output (`channel_hls.rs`).

> A GStreamer compositor pipeline is in active development behind the `gstreamer` Cargo
> feature. The media engine that ships today is ffmpeg.

## Deploy on a VPS (one command)

On a fresh Linux server (Ubuntu, Debian, Fedora, etc., x86_64), run:

```sh
curl -fsSL https://raw.githubusercontent.com/muxshed/shed/main/install.sh | sudo bash
```

The installer:

1. Installs Docker if it's missing.
2. Asks for an optional domain. Point the domain's DNS A record at the server first. With a
   domain you get automatic HTTPS through Caddy and Let's Encrypt. Browser guests,
   talkback and camera/mic need HTTPS, so use a domain if you want those features.
3. Runs the prebuilt `ghcr.io/muxshed/shed` image from `/opt/muxshed`, so nothing is
   compiled on the server.
4. Opens the needed ports if `ufw` or `firewalld` is active.
5. Completes first-run setup, sets a random admin password, and prints your login and API
   key. They're also saved to `/opt/muxshed/credentials.txt`.

To **update**, run the same command again. Your settings, database and media are kept.

For unattended installs, pass settings as environment variables:

```sh
curl -fsSL https://raw.githubusercontent.com/muxshed/shed/main/install.sh \
  | sudo MUXSHED_DOMAIN=live.example.com MUXSHED_EMAIL=you@example.com MUXSHED_YES=1 bash
```

| Variable | Default | Description |
|----------|---------|-------------|
| `MUXSHED_DOMAIN` | *(none)* | Domain for automatic HTTPS. Empty means `http://SERVER_IP:8080` |
| `MUXSHED_EMAIL` | *(none)* | Email for Let's Encrypt certificate notices |
| `MUXSHED_VERSION` | `latest` | Image tag to run, e.g. `1.9.0` |
| `MUXSHED_DIR` | `/opt/muxshed` | Install directory |
| `MUXSHED_YES` | `0` | `1` = never prompt |

Good to know:

- **Ports.** If your provider has a cloud firewall (AWS, GCP, Oracle, Hetzner, etc.),
  allow TCP 80/443 (or 8080 without a domain) and 1935 (RTMP), plus UDP 9000-9099 (SRT)
  and UDP 32768-60999 (WebRTC guests/WHIP). The installer prints the exact list.
- **NAT'd clouds.** If the server's public IP isn't on its network interface (AWS, GCP,
  Oracle), add a STUN server such as `stun:stun.l.google.com:19302` under
  **Guests → Connectivity** so WebRTC can find the public address.
- **Files.** `/opt/muxshed/config` holds the database and `/opt/muxshed/data` holds
  media and recordings. Back up both.
- **Manage.** `cd /opt/muxshed`, then `docker compose logs -f`, `docker compose restart`,
  or `docker compose down`. Change settings in `/opt/muxshed/.env` and run
  `docker compose up -d`.
- The container uses host networking so WebRTC can advertise the server's real address.
  It needs Docker on Linux.

## Requirements

### Source (local development)

- Rust 1.88+ and Cargo
- Node.js 22.17+ and npm
- **ffmpeg** for RTMP ingest/fan-out, recording, and the public watch page (HLS)

### Docker / Podman

- Docker 24+ or Podman 4+
- docker compose or podman-compose

## Installing Dependencies from Source

### Rust

```sh
# Install via rustup (https://rustup.rs)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

### Node.js

```sh
# Install via nvm (https://github.com/nvm-sh/nvm)
nvm install 20
nvm use 20
```

### ffmpeg

ffmpeg powers RTMP ingest/fan-out, recording, and the public watch page (HLS). The Docker
images bundle it; for local development install it from your package manager:

```sh
# macOS
brew install ffmpeg

# Ubuntu / Debian
sudo apt-get update && sudo apt-get install -y ffmpeg

# Fedora / RHEL
sudo dnf install -y ffmpeg

# Arch Linux
sudo pacman -S ffmpeg
```

Verify with `ffmpeg -version`.

## Quick Start

### Source

```sh
./dev.sh
```

This builds and runs the API on `http://localhost:8080` and the frontend dev server on `http://localhost:5173`. The frontend proxies API requests to the backend automatically.

On first run, a default API key is printed to the console. Copy it and enter it in the frontend when prompted.

### Docker

```sh
./dev-docker.sh
```

Builds a dev image (stub controller, debug logging) and starts on `http://localhost:8080`. The frontend is served directly by the API.

### Podman

```sh
./dev-podman.sh
```

Same as Docker but uses `podman compose`.

### Production Docker

For a server, use the [one-command installer](#deploy-on-a-vps-one-command), which runs
the prebuilt image. To build the production image (ffmpeg-based) yourself instead:

```sh
cd docker
docker compose up --build
```

Ports:

| Port | Protocol | Purpose |
|------|----------|---------|
| 8080 | TCP | Web UI + API |
| 1935 | TCP | RTMP ingest |
| 9000 | UDP | SRT ingest |
| 8443 | TCP | WebRTC signalling |

## Configuration

All configuration is via environment variables. See `.env.example` for the full list.

| Variable | Default | Description |
|----------|---------|-------------|
| `MUXSHED_LISTEN_ADDR` | `0.0.0.0:8080` | API server bind address |
| `MUXSHED_RTMP_PORT` | `1935` | RTMP ingest port |
| `MUXSHED_DB_PATH` | `muxshed.db` | SQLite database file path |
| `MUXSHED_DATA_DIR` | `data` | Directory for recordings, stingers, etc. |
| `MUXSHED_WEB_DIR` | *(none)* | Path to built frontend assets (set automatically in Docker) |
| `MUXSHED_HEADLESS` | `false` | Run API-only, no web UI (see below) |
| `MUXSHED_API_KEY` | *(none)* | Preseed an admin API key at startup (used in headless mode) |
| `MUXSHED_LOG_LEVEL` | `info` | Log level: trace, debug, info, warn, error |
| `RUST_LOG` | `info` | Rust log filter (overrides `MUXSHED_LOG_LEVEL` for fine-grained control) |

## Headless Mode

Run Muxshed API-only, with no web UI, for CLI or API workflows. Set
`MUXSHED_HEADLESS=true` and preseed a key with `MUXSHED_API_KEY`. The full API is
available; the root returns a JSON notice instead of the app. A slim image without
the web build stage is at `docker/Dockerfile.headless`.

```sh
MUXSHED_HEADLESS=true MUXSHED_API_KEY=mxs_your_key ./target/release/muxshed-api
```

Interactive API docs are served on every instance at `/api/v1/docs` (Scalar), with the
OpenAPI document at `/api/v1/openapi.json`.

## Running Tests

```sh
# Rust tests (API integration tests)
cargo test --workspace

# Frontend type checking
cd web && npx svelte-check

# Frontend build
cd web && npm run build
```

## API

All endpoints are under `/api/v1/`. Authentication is via `X-API-Key` header or `?key=` query parameter.

Key endpoints:

```
POST   /api/v1/stream/start          Start streaming to all enabled destinations
POST   /api/v1/stream/stop           Stop streaming
GET    /api/v1/status                Pipeline state

GET    /api/v1/failover              Program failover config (PUT to update)

GET    /api/v1/sources               List sources
POST   /api/v1/sources               Create source (auto-generates RTMP stream key)

GET    /api/v1/scenes                List scenes
POST   /api/v1/scenes/:id/activate   Switch to scene

GET    /api/v1/destinations          List destinations
POST   /api/v1/destinations          Create destination

POST   /api/v1/transition/stinger    Trigger stinger transition

POST   /api/v1/record/start          Start recording
POST   /api/v1/record/stop           Stop recording

GET    /api/v1/schedules             List schedules
POST   /api/v1/schedules             Create a schedule
POST   /api/v1/schedules/:id/run     Air a schedule now

GET    /api/v1/ws?key=API_KEY        WebSocket for real-time state updates
```

## Docker Volumes

| Container Path | Purpose |
|----------------|---------|
| `/config` | Database and configuration |
| `/config/recordings` | Local recordings |
| `/config/stingers` | Stinger transition files |

## Unraid

An Unraid community app template is included at `docker/unraid-template.xml`.

## License

[GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only)

Muxshed is free software: self-host it, modify it, and run it however you like. If you
run a modified version as a network service, the AGPL requires you to offer your users
the corresponding source. See [LICENSE](LICENSE) for full terms.
