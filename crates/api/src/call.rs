// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

//! Two-way guest call.
//!
//! Each connected guest, and the host on the talkback page, publishes a feed.
//! A subscriber gets a feed's RTP forwarded as-is over its own peer connection
//! (WHEP style), with no decode or re-encode, so latency stays low and the
//! publisher's audio and video timing is kept. A guest is never sent their own
//! feed, which gives each guest a mix-minus of everyone else.
//!
//! The room decides who receives whom. A guest in the green room sees and hears
//! only the host, and their audio is replaced with silence on every path that
//! can reach air: the switcher ingest and the per-guest OBS feeds.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use tokio::sync::{broadcast, watch, Notify, RwLock};
use uuid::Uuid;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtp::packet::Packet;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTPCodecType};
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::{TrackLocal, TrackLocalWriter};
use webrtc::track::track_remote::TrackRemote;

use crate::state::AppState;

/// Participant id of the host's talkback feed. Guests use their guest id.
pub const HOST_ID: Uuid = Uuid::nil();

/// A 20 ms Opus frame (CELT fullband, mono) that decodes to silence.
pub const OPUS_SILENCE: [u8; 3] = [0xf8, 0xff, 0xfe];

/// How long a subscriber waits for a new feed's first packets.
const CODEC_WAIT: Duration = Duration::from_secs(5);
/// A subscriber that has not connected by then is dropped.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Who is on the receiving end of a subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    /// The host's talkback page.
    Host,
    /// A guest's return feed.
    Guest(Uuid),
    /// A per-guest output for OBS or another WHEP player.
    Output,
}

/// Green room membership and the host's talk target.
#[derive(Debug, Clone, Default)]
pub struct Room {
    green_room: HashSet<Uuid>,
    talk_to: Option<Uuid>,
}

impl Room {
    pub fn on_air(&self, guest: Uuid) -> bool {
        !self.green_room.contains(&guest)
    }

    /// The guest the host is talking to privately. None means everyone.
    pub fn talk_to(&self) -> Option<Uuid> {
        self.talk_to
    }

    /// Whether `viewer` may receive `publisher`'s feed at all.
    pub fn can_receive(&self, viewer: Viewer, publisher: Uuid) -> bool {
        match viewer {
            Viewer::Host | Viewer::Output => publisher != HOST_ID,
            Viewer::Guest(g) if publisher == g => false,
            Viewer::Guest(_) if publisher == HOST_ID => true,
            Viewer::Guest(g) => self.on_air(g) && self.on_air(publisher),
        }
    }

    /// Whether `viewer` gets `publisher`'s audio, rather than silence.
    pub fn can_hear(&self, viewer: Viewer, publisher: Uuid) -> bool {
        if !self.can_receive(viewer, publisher) {
            return false;
        }
        match viewer {
            Viewer::Output => self.on_air(publisher),
            Viewer::Guest(g) if publisher == HOST_ID => self.talk_to.is_none_or(|t| t == g),
            _ => true,
        }
    }
}

/// A participant as listed to a viewer.
#[derive(Debug, Clone, Serialize)]
pub struct Participant {
    pub id: Uuid,
    /// Changes each time the participant (re)publishes.
    pub feed: Uuid,
    pub name: String,
    pub host: bool,
    pub on_air: bool,
    pub video: bool,
}

/// One publisher's media, fanned out to its subscribers.
pub struct Feed {
    pub id: Uuid,
    /// Unique per publish, so clients can tell a reconnect from the same feed.
    pub feed_id: Uuid,
    pub name: String,
    /// The guest's ephemeral switcher source. None for the host.
    pub source_id: Option<Uuid>,
    pub has_video: bool,
    video: broadcast::Sender<Packet>,
    audio: broadcast::Sender<Packet>,
    video_codec: watch::Sender<Option<RTCRtpCodecCapability>>,
    audio_codec: watch::Sender<Option<RTCRtpCodecCapability>>,
    keyframe: Notify,
    ended: watch::Sender<bool>,
}

impl Feed {
    fn new(id: Uuid, name: String, source_id: Option<Uuid>, has_video: bool) -> Self {
        Self {
            id,
            feed_id: Uuid::new_v4(),
            name,
            source_id,
            has_video,
            video: broadcast::channel(1024).0,
            audio: broadcast::channel(256).0,
            video_codec: watch::channel(None).0,
            audio_codec: watch::channel(None).0,
            keyframe: Notify::new(),
            ended: watch::channel(false).0,
        }
    }

    /// Record the codec of the publisher's track. Call once a packet has been
    /// read from it, since webrtc-rs only fills the codec in after that.
    pub fn set_codec(&self, kind: RTPCodecType, codec: RTCRtpCodecCapability) {
        let tx = if kind == RTPCodecType::Video {
            &self.video_codec
        } else {
            &self.audio_codec
        };
        tx.send_replace(Some(codec));
    }

    /// Fan one of the publisher's packets out to the subscribers.
    pub fn push(&self, kind: RTPCodecType, packet: &Packet) {
        let tx = if kind == RTPCodecType::Video {
            &self.video
        } else {
            &self.audio
        };
        let _ = tx.send(packet.clone());
    }

    /// Resolves when a subscriber needs a keyframe from the publisher.
    pub async fn keyframe_wanted(&self) {
        self.keyframe.notified().await
    }

    fn end(&self) {
        self.ended.send_replace(true);
    }
}

pub struct Call {
    feeds: RwLock<HashMap<Uuid, Arc<Feed>>>,
    room: watch::Sender<Room>,
    host_peer: RwLock<Option<Arc<RTCPeerConnection>>>,
    /// Subscriber peers by session id, for WHEP DELETE.
    sessions: RwLock<HashMap<Uuid, Arc<RTCPeerConnection>>>,
}

impl Default for Call {
    fn default() -> Self {
        Self {
            feeds: RwLock::new(HashMap::new()),
            room: watch::channel(Room::default()).0,
            host_peer: RwLock::new(None),
            sessions: RwLock::new(HashMap::new()),
        }
    }
}

#[derive(Debug)]
pub enum CallError {
    NotFound,
    Forbidden,
    Failed(String),
}

impl Call {
    /// Register a publisher's feed, replacing (and ending) any previous one.
    pub async fn publish(
        &self,
        id: Uuid,
        name: String,
        source_id: Option<Uuid>,
        has_video: bool,
    ) -> Arc<Feed> {
        let feed = Arc::new(Feed::new(id, name, source_id, has_video));
        if let Some(old) = self.feeds.write().await.insert(id, feed.clone()) {
            old.end();
        }
        feed
    }

    /// Remove the feed that belongs to a guest's switcher source.
    pub async fn unpublish_source(&self, source_id: &Uuid) {
        let mut feeds = self.feeds.write().await;
        let id = feeds
            .iter()
            .find(|(_, f)| f.source_id.as_ref() == Some(source_id))
            .map(|(id, _)| *id);
        if let Some(feed) = id.and_then(|id| feeds.remove(&id)) {
            feed.end();
            // Don't leave the host talking privately to someone who left.
            self.room.send_if_modified(|r| {
                let was = r.talk_to == Some(feed.id);
                if was {
                    r.talk_to = None;
                }
                was
            });
        }
    }

    async fn unpublish(&self, feed: &Arc<Feed>) {
        let mut feeds = self.feeds.write().await;
        if feeds.get(&feed.id).is_some_and(|f| Arc::ptr_eq(f, feed)) {
            feeds.remove(&feed.id);
        }
        feed.end();
    }

    pub async fn feed(&self, id: &Uuid) -> Option<Arc<Feed>> {
        self.feeds.read().await.get(id).cloned()
    }

    pub fn room(&self) -> Room {
        self.room.borrow().clone()
    }

    pub fn on_air(&self, guest: Uuid) -> bool {
        self.room.borrow().on_air(guest)
    }

    pub fn set_on_air(&self, guest: Uuid, on_air: bool) {
        self.room.send_modify(|r| {
            if on_air {
                r.green_room.remove(&guest);
            } else {
                r.green_room.insert(guest);
            }
        });
    }

    pub fn set_talk_to(&self, guest: Option<Uuid>) {
        self.room.send_modify(|r| r.talk_to = guest);
    }

    /// Drop a deleted guest from the room state.
    pub fn forget(&self, guest: Uuid) {
        self.room.send_modify(|r| {
            r.green_room.remove(&guest);
            if r.talk_to == Some(guest) {
                r.talk_to = None;
            }
        });
    }

    /// The live feeds `viewer` may receive, host first, then by name.
    pub async fn participants(&self, viewer: Viewer) -> Vec<Participant> {
        let room = self.room();
        let mut list: Vec<Participant> = self
            .feeds
            .read()
            .await
            .values()
            .filter(|f| room.can_receive(viewer, f.id))
            .map(|f| Participant {
                id: f.id,
                feed: f.feed_id,
                name: f.name.clone(),
                host: f.id == HOST_ID,
                on_air: f.id == HOST_ID || room.on_air(f.id),
                video: f.has_video,
            })
            .collect();
        list.sort_by(|a, b| b.host.cmp(&a.host).then_with(|| a.name.cmp(&b.name)));
        list
    }

    /// Close a subscriber session (WHEP DELETE). Returns false if unknown.
    pub async fn close_session(&self, session: &Uuid) -> bool {
        let pc = self.sessions.write().await.remove(session);
        match pc {
            Some(pc) => {
                tokio::spawn(async move {
                    let _ = pc.close().await;
                });
                true
            }
            None => false,
        }
    }
}

/// Whether an SDP offer carries a video section that will send media.
pub fn offer_has_video(sdp: &str) -> bool {
    let mut in_video = false;
    let mut video = false;
    for line in sdp.lines() {
        let line = line.trim();
        if let Some(m) = line.strip_prefix("m=") {
            if in_video && video {
                return true;
            }
            in_video = m.starts_with("video ") && !m.starts_with("video 0 ");
            video = in_video;
        } else if in_video && (line == "a=inactive" || line == "a=recvonly") {
            video = false;
        }
    }
    in_video && video
}

/// Accept the host's talkback offer (mic, and camera if offered) and publish
/// it to the guests. Replaces any earlier host session.
pub async fn publish_host(
    state: Arc<AppState>,
    name: String,
    offer_sdp: String,
) -> Result<String, String> {
    leave_host(&state).await;

    let has_video = offer_has_video(&offer_sdp);
    let pc = crate::webrtc_ingest::build_peer(&state).await?;
    let feed = state.call.publish(HOST_ID, name, None, has_video).await;

    let track_feed = Arc::downgrade(&feed);
    let pli_pc = Arc::downgrade(&pc);
    pc.on_track(Box::new(move |track, _, _| {
        if let Some(feed) = track_feed.upgrade() {
            tokio::spawn(pump_track(track, feed, pli_pc.clone()));
        }
        Box::pin(async {})
    }));

    let st = state.clone();
    let state_feed = feed.clone();
    pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
        let st = st.clone();
        let feed = state_feed.clone();
        Box::pin(async move {
            if matches!(s, RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) {
                st.call.unpublish(&feed).await;
            }
        })
    }));

    let answer = negotiate(&pc, offer_sdp).await;
    match answer {
        Ok(sdp) => {
            *state.call.host_peer.write().await = Some(pc);
            Ok(sdp)
        }
        Err(e) => {
            state.call.unpublish(&feed).await;
            let _ = pc.close().await;
            Err(e)
        }
    }
}

/// End the host's talkback session, if any.
pub async fn leave_host(state: &AppState) {
    let pc = state.call.host_peer.write().await.take();
    if let Some(feed) = state.call.feed(&HOST_ID).await {
        state.call.unpublish(&feed).await;
    }
    if let Some(pc) = pc {
        tokio::spawn(async move {
            let _ = pc.close().await;
        });
    }
}

/// Read a host track into its feed and answer keyframe requests with a PLI.
async fn pump_track(
    track: Arc<TrackRemote>,
    feed: Arc<Feed>,
    pc: std::sync::Weak<RTCPeerConnection>,
) {
    let kind = track.kind();
    let Ok((first, _)) = track.read_rtp().await else {
        return;
    };
    feed.set_codec(kind, track.codec().capability);

    if kind == RTPCodecType::Video {
        let ssrc = track.ssrc();
        let f = feed.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = f.keyframe_wanted() => {}
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let Some(pc) = pc.upgrade() else { break };
                let pli = PictureLossIndication {
                    sender_ssrc: 0,
                    media_ssrc: ssrc,
                };
                if pc.write_rtcp(&[Box::new(pli)]).await.is_err() {
                    break;
                }
            }
        });
    }

    feed.push(kind, &first);
    while let Ok((packet, _)) = track.read_rtp().await {
        feed.push(kind, &packet);
    }
}

/// Subscribe `viewer` to `publisher`'s feed. Takes a WHEP offer and returns the
/// session id (for DELETE) and the SDP answer.
pub async fn subscribe(
    state: Arc<AppState>,
    viewer: Viewer,
    publisher: Uuid,
    offer_sdp: String,
) -> Result<(Uuid, String), CallError> {
    let feed = state.call.feed(&publisher).await.ok_or(CallError::NotFound)?;
    if !state.call.room.borrow().can_receive(viewer, publisher) {
        return Err(CallError::Forbidden);
    }

    let audio_codec = wait_codec(feed.audio_codec.subscribe()).await;
    let video_codec = if feed.has_video {
        wait_codec(feed.video_codec.subscribe()).await
    } else {
        None
    };
    if audio_codec.is_none() && video_codec.is_none() {
        return Err(CallError::NotFound);
    }

    let pc = crate::webrtc_ingest::build_peer(&state)
        .await
        .map_err(CallError::Failed)?;
    let session = Uuid::new_v4();
    let (closed_tx, closed_rx) = watch::channel(false);

    // One stream id for both tracks, so the browser lip-syncs them.
    let stream_id = feed.id.to_string();
    let mut tracks = Vec::new();
    for (kind, codec) in [
        (RTPCodecType::Audio, audio_codec),
        (RTPCodecType::Video, video_codec),
    ] {
        let Some(codec) = codec else { continue };
        let label = if kind == RTPCodecType::Video { "video" } else { "audio" };
        let track = Arc::new(TrackLocalStaticRTP::new(
            codec,
            label.to_owned(),
            stream_id.clone(),
        ));
        let sender = pc
            .add_track(track.clone() as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .map_err(|e| CallError::Failed(format!("add track: {}", e)))?;
        // Drain RTCP so the interceptors run; pass keyframe requests upstream.
        let f = feed.clone();
        tokio::spawn(async move {
            while let Ok((packets, _)) = sender.read_rtcp().await {
                let wants_keyframe = packets.iter().any(|p| {
                    p.as_any().is::<PictureLossIndication>() || p.as_any().is::<FullIntraRequest>()
                });
                if wants_keyframe {
                    f.keyframe.notify_one();
                }
            }
        });
        tracks.push((kind, track));
    }

    let st = state.clone();
    pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
        let st = st.clone();
        let closed_tx = closed_tx.clone();
        Box::pin(async move {
            if matches!(s, RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) {
                closed_tx.send_replace(true);
                st.call.close_session(&session).await;
            }
        })
    }));

    let answer = match negotiate(&pc, offer_sdp).await {
        Ok(a) => a,
        Err(e) => {
            let _ = pc.close().await;
            return Err(CallError::Failed(e));
        }
    };

    state.call.sessions.write().await.insert(session, pc.clone());

    for (kind, track) in tracks {
        let rx = if kind == RTPCodecType::Video {
            feed.video.subscribe()
        } else {
            feed.audio.subscribe()
        };
        tokio::spawn(forward(
            state.clone(),
            session,
            track,
            rx,
            feed.clone(),
            viewer,
            kind,
            closed_rx.clone(),
        ));
    }
    feed.keyframe.notify_one();

    let st = state.clone();
    let watch_pc = Arc::downgrade(&pc);
    tokio::spawn(async move {
        tokio::time::sleep(CONNECT_TIMEOUT).await;
        let connected = watch_pc
            .upgrade()
            .is_some_and(|pc| pc.connection_state() == RTCPeerConnectionState::Connected);
        if !connected {
            st.call.close_session(&session).await;
        }
    });

    Ok((session, answer))
}

async fn wait_codec(
    mut rx: watch::Receiver<Option<RTCRtpCodecCapability>>,
) -> Option<RTCRtpCodecCapability> {
    tokio::time::timeout(CODEC_WAIT, rx.wait_for(Option::is_some))
        .await
        .ok()?
        .ok()?
        .clone()
}

/// Forward one feed track to one subscriber until either side goes away or the
/// room stops letting the viewer receive it.
#[allow(clippy::too_many_arguments)]
async fn forward(
    state: Arc<AppState>,
    session: Uuid,
    track: Arc<TrackLocalStaticRTP>,
    mut rx: broadcast::Receiver<Packet>,
    feed: Arc<Feed>,
    viewer: Viewer,
    kind: RTPCodecType,
    closed: watch::Receiver<bool>,
) {
    let room = state.call.room.subscribe();
    let ended = until_true(feed.ended.subscribe());
    let closed = until_true(closed);
    tokio::pin!(ended, closed);
    let audio = kind == RTPCodecType::Audio;
    loop {
        tokio::select! {
            r = rx.recv() => match r {
                Ok(mut packet) => {
                    if packet.payload.is_empty() {
                        continue;
                    }
                    let (receive, hear) = {
                        let r = room.borrow();
                        (r.can_receive(viewer, feed.id), r.can_hear(viewer, feed.id))
                    };
                    if !receive {
                        break;
                    }
                    if audio && !hear {
                        packet.payload = Bytes::from_static(&OPUS_SILENCE);
                    }
                    // Extension ids are negotiated per peer connection.
                    packet.header.extension = false;
                    packet.header.extensions.clear();
                    let _ = track.write_rtp(&packet).await;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if !audio {
                        feed.keyframe.notify_one();
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = &mut closed => break,
            _ = &mut ended => break,
        }
    }
    state.call.close_session(&session).await;
}

/// Resolves once the flag is set or its sender is gone.
async fn until_true(mut rx: watch::Receiver<bool>) {
    loop {
        let set = *rx.borrow_and_update();
        if set || rx.changed().await.is_err() {
            return;
        }
    }
}

/// Apply a remote offer and return the gathered answer.
async fn negotiate(pc: &Arc<RTCPeerConnection>, offer_sdp: String) -> Result<String, String> {
    let offer = RTCSessionDescription::offer(offer_sdp).map_err(|e| format!("bad offer: {}", e))?;
    pc.set_remote_description(offer)
        .await
        .map_err(|e| format!("set remote description: {}", e))?;
    let answer = pc
        .create_answer(None)
        .await
        .map_err(|e| format!("create answer: {}", e))?;
    let mut gather = pc.gathering_complete_promise().await;
    pc.set_local_description(answer)
        .await
        .map_err(|e| format!("set local description: {}", e))?;
    let _ = gather.recv().await;
    pc.local_description()
        .await
        .map(|d| d.sdp)
        .ok_or_else(|| "no local description after gathering".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (Uuid, Uuid) {
        (Uuid::new_v4(), Uuid::new_v4())
    }

    #[test]
    fn guest_never_receives_own_feed() {
        let (a, _) = ids();
        let room = Room::default();
        assert!(!room.can_receive(Viewer::Guest(a), a));
        assert!(!room.can_hear(Viewer::Guest(a), a));
    }

    #[test]
    fn on_air_guests_receive_each_other_and_the_host() {
        let (a, b) = ids();
        let room = Room::default();
        assert!(room.can_hear(Viewer::Guest(a), b));
        assert!(room.can_hear(Viewer::Guest(a), HOST_ID));
        assert!(room.can_hear(Viewer::Host, a));
        assert!(!room.can_receive(Viewer::Host, HOST_ID));
    }

    #[test]
    fn green_room_guest_only_has_the_host() {
        let (a, b) = ids();
        let mut room = Room::default();
        room.green_room.insert(a);
        assert!(room.can_hear(Viewer::Guest(a), HOST_ID));
        assert!(!room.can_receive(Viewer::Guest(a), b));
        assert!(!room.can_receive(Viewer::Guest(b), a));
        assert!(room.can_hear(Viewer::Host, a));
    }

    #[test]
    fn green_room_guest_is_silent_on_outputs() {
        let (a, b) = ids();
        let mut room = Room::default();
        room.green_room.insert(a);
        assert!(room.can_receive(Viewer::Output, a));
        assert!(!room.can_hear(Viewer::Output, a));
        assert!(room.can_hear(Viewer::Output, b));
        assert!(!room.can_receive(Viewer::Output, HOST_ID));
    }

    #[test]
    fn talk_to_limits_host_audio_to_one_guest() {
        let (a, b) = ids();
        let room = Room {
            talk_to: Some(a),
            ..Default::default()
        };
        assert!(room.can_hear(Viewer::Guest(a), HOST_ID));
        assert!(!room.can_hear(Viewer::Guest(b), HOST_ID));
        assert!(room.can_receive(Viewer::Guest(b), HOST_ID));
        assert!(room.can_hear(Viewer::Guest(b), a));
    }

    #[test]
    fn offer_video_detection() {
        let both = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=sendrecv\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=sendonly\r\n";
        let audio_only = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=sendonly\r\n";
        let inactive = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=inactive\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n";
        assert!(offer_has_video(both));
        assert!(!offer_has_video(audio_only));
        assert!(!offer_has_video(inactive));
    }
}
