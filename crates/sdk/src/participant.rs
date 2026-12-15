//! One participant: a node on a network, with a voice.
//!
//! Starting one gives two things. The [`Participant`] is the node as its owner sees it: a
//! key of its own, an endpoint, a running engine for the meeting a secret names. The
//! [`Call`] is its voice, samples in and samples out, and may go to another thread (the
//! one that serves the sound card) while the participant stays with whoever decides
//! what the node does.
//!
//! A participant makes invitations and takes them:
//!
//! - [`ticket`](Participant::ticket): an invitation with this participant as the way in;
//! - [`join`](Participant::join) with [`entry_points`] of a ticket someone gave;
//! - [`reply_to`](Participant::reply_to) and [`reach`](Participant::reach): the ticket
//!   coming back, for a joiner nobody can answer (design section 3).
//!
//! It does nothing until told to [`create_meeting`](Participant::create_meeting) or to
//! [`join`](Participant::join).

use crate::engine::{Controller, Status, VideoPort};
use crate::{Call, Engine, EngineConfig};
use palaver_khef_core::LinkWatchConfig;
use palaver_media::jitter::Config as JitterConfig;
use palaver_media::{Channels, CodecError, EncoderConfig};
use palaver_net::admission::{AdmissionKey, Admitted};
use palaver_net::identity::{Identity, meeting_tag};
use palaver_net::memory::MemoryNetwork;
use palaver_net::quic::{BindError, QuicEndpoint, QuicOptions};
use palaver_net::reach::{self, Network, STUN_PATIENCE, StunConfig, StunMode, is_public, resolve};
use palaver_net::transport::{Endpoint, Peer};
use palaver_proto::{
    EntryPoint, MAX_ENTRY_POINTS, MediaTrack, Redacted, SECRET_BYTES, Secret, Shape, Signer,
    Source, Ticket,
};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use tokio::sync::watch;

/// How a participant shows itself and handles sound.
#[derive(Debug, Clone)]
pub struct Options {
    /// The name the user chose.
    pub name: String,
    /// How its voice is encoded, and in how many channels.
    pub encoder: EncoderConfig,
    pub jitter: JitterConfig,
    /// The channels it plays in.
    pub playout: Channels,
    /// The sizes of its camera it offers the meeting, if it has one. Nothing is made
    /// of any until somebody watches it: see [`Participant::video`]. They can be
    /// changed later ([`Participant::offer_cameras`]).
    pub cameras: Vec<Offer>,
}

/// One size of a participant's camera on offer: a video track of the meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// What the track is called among this participant's. A label: whoever watches
    /// chooses by the shape.
    pub name: Vec<u8>,
    pub shape: Shape,
}

impl Offer {
    /// The sizes to offer of a camera whose pictures are `width` by `height`: whole,
    /// halved and quartered, as far as each divides evenly and is at least 90 high.
    /// Each is called by its height ("360p") and coded at a rate to suit it: 1500
    /// kbit/s from 720 high, 500 from 360, 150 below.
    #[must_use]
    pub fn sizes_of(width: u32, height: u32, per_second: u32) -> Vec<Self> {
        [1u32, 2, 4]
            .into_iter()
            .filter(|by| width.is_multiple_of(by * 2) && height.is_multiple_of(by * 2))
            .map(|by| (width / by, height / by))
            .filter(|(_, tall)| *tall >= 90)
            .map(|(across, tall)| Self {
                name: format!("{tall}p").into_bytes(),
                shape: Shape {
                    width: across,
                    height: tall,
                    per_second,
                    bitrate: match tall {
                        720.. => 1_500_000,
                        360.. => 500_000,
                        _ => 150_000,
                    },
                },
            })
            .collect()
    }

    fn track(self) -> MediaTrack {
        MediaTrack {
            audio: false,
            source: Source::Main,
            rendition: self.name,
            shape: Some(self.shape),
        }
    }
}

/// The track of a participant's microphone.
fn microphone() -> MediaTrack {
    MediaTrack {
        audio: true,
        source: Source::Main,
        rendition: b"opus".to_vec(),
        shape: None,
    }
}

impl Options {
    /// One channel each way and the usual settings, under `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            encoder: EncoderConfig::default(),
            jitter: JitterConfig::default(),
            playout: Channels::Mono,
            cameras: Vec::new(),
        }
    }
}

/// Why a participant could not be started.
#[derive(Debug)]
pub enum StartError {
    /// The operating system would not give random bytes for a key.
    NoRandomness,
    /// Another endpoint on the network already has this key.
    KeyInUse,
    /// The meeting secret could not be turned into keys.
    Derivation,
    Codec(CodecError),
    /// The QUIC endpoint could not be opened.
    Bind(BindError),
}

/// A node on a network, as its owner sees it.
pub struct Participant {
    control: Controller,
    /// Where others can find it.
    address: Peer,
    /// The QUIC endpoint it runs on, if it is on the network.
    quic: Option<Arc<QuicEndpoint>>,
    /// The engine's door for video, until someone takes it.
    video: Option<VideoPort>,
}

impl Participant {
    /// A participant on an in-memory network, for a meeting with this secret, and its
    /// voice. Must be called inside a tokio runtime.
    ///
    /// # Errors
    ///
    /// When the operating system gives no random bytes for a key, the network already
    /// has an endpoint with that key, the secret cannot be turned into keys, or the
    /// codec cannot be set up.
    pub fn on_memory(
        network: &MemoryNetwork,
        secret: &Secret<[u8; SECRET_BYTES]>,
        options: Options,
    ) -> Result<(Self, Call), StartError> {
        let identity = Identity::generate().map_err(|_| StartError::NoRandomness)?;
        let endpoint = network
            .endpoint(identity.public_key())
            .ok_or(StartError::KeyInUse)?;
        Self::start(endpoint, identity, secret, options, Vec::new(), None)
    }

    /// A participant on the network, over QUIC, for a meeting with this secret, and its
    /// voice. It tells
    /// the meeting it can be reached at `advertise`; if that is empty, at the address it
    /// is bound to, with the machine's outward address in place of "every interface".
    /// Must be called inside a tokio runtime.
    ///
    /// # Errors
    ///
    /// When the operating system gives no random bytes for a key, the QUIC endpoint
    /// cannot be opened, the secret cannot be turned into keys, or the codec cannot be
    /// set up.
    pub fn on_quic(
        quic: QuicOptions,
        advertise: Vec<SocketAddr>,
        secret: &Secret<[u8; SECRET_BYTES]>,
        options: Options,
    ) -> Result<(Self, Call), StartError> {
        let identity = Identity::generate().map_err(|_| StartError::NoRandomness)?;
        let endpoint = Arc::new(QuicEndpoint::bind(&identity, quic).map_err(StartError::Bind)?);
        let advertise = if advertise.is_empty() {
            endpoint
                .local_address()
                .and_then(reachable_form)
                .into_iter()
                .collect()
        } else {
            advertise
        };
        let quic = Some(Arc::clone(&endpoint));
        Self::start(endpoint, identity, secret, options, advertise, quic)
    }

    fn start<E: Endpoint>(
        endpoint: E,
        identity: Identity,
        secret: &Secret<[u8; SECRET_BYTES]>,
        options: Options,
        addresses: Vec<SocketAddr>,
        quic: Option<Arc<QuicEndpoint>>,
    ) -> Result<(Self, Call), StartError> {
        let key = AdmissionKey::from_meeting_secret(secret).ok_or(StartError::Derivation)?;
        let address = Peer {
            key: identity.public_key(),
            addresses: addresses.iter().copied().map(Redacted::new).collect(),
        };
        let mut tracks = vec![microphone()];
        tracks.extend(options.cameras.into_iter().map(Offer::track));
        let config = EngineConfig {
            meeting: meeting_tag(secret).ok_or(StartError::Derivation)?,
            name: options.name,
            tracks,
            addresses,
            link_watch: LinkWatchConfig::default(),
        };
        let mut engine = Engine::start(Admitted::new(endpoint, key), identity, config);
        let video = engine.video();
        let control = engine.controller();
        let call = Call::new(engine, options.encoder, options.jitter, options.playout)
            .map_err(StartError::Codec)?;
        Ok((
            Self {
                control,
                address,
                quic,
                video,
            },
            call,
        ))
    }

    /// Find out what kind of network this is on, asking STUN servers if `config` says
    /// to. A public address that is learned is added to those given to the meeting and
    /// put in tickets. A participant not on the network learns nothing.
    pub async fn find_network(&mut self, config: &StunConfig) -> Network {
        let (Some(quic), Some(local)) = (&self.quic, self.address.addresses.first()) else {
            return Network::Unknown;
        };
        let network = reach::find(quic, *local.reveal(), config).await;
        if let Some(public) = network.public_address().map(Redacted::new)
            && !self.address.addresses.contains(&public)
        {
            self.address.addresses.push(public);
            let all = self.address.addresses.iter().map(|a| *a.reveal()).collect();
            self.control.set_addresses(all).await;
        }
        network
    }

    /// [`find_network`](Self::find_network) with the usual settings: the STUN servers
    /// `names` (host names with ports) are asked only if this node has no public address
    /// of its own, and their names are looked up only then, because a lookup can take
    /// seconds. With no names, nobody is asked.
    pub async fn find_network_asking(&mut self, names: &[String]) -> Network {
        let local = self.address.addresses.first().map(|a| *a.reveal());
        let servers = match local {
            Some(local) if !is_public(local.ip()) => resolve(names, local).await,
            _ => Vec::new(),
        };
        let config = StunConfig {
            mode: if names.is_empty() {
                StunMode::Never
            } else {
                StunMode::WhenNeeded
            },
            servers,
            patience: STUN_PATIENCE,
        };
        self.find_network(&config).await
    }

    /// Where others can find it.
    #[must_use]
    pub const fn address(&self) -> &Peer {
        &self.address
    }

    /// An invitation to the meeting with `secret`, with this participant as the way in.
    #[must_use]
    pub fn ticket(&self, secret: &Secret<[u8; SECRET_BYTES]>) -> Ticket {
        Ticket {
            secret: Secret::new(*secret.expose()),
            entry_points: vec![EntryPoint {
                key: self.address.key,
                addresses: self.address.addresses.clone(),
            }],
        }
    }

    /// The ticket to send back to whoever gave `invitation`, when this participant could
    /// not get in by it: the same meeting, with this participant first among the ways
    /// in. A member who is given it can [`reach`](Self::reach) for this one.
    #[must_use]
    pub fn reply_to(&self, invitation: &Ticket) -> Ticket {
        let mut reply = self.ticket(&invitation.secret);
        reply
            .entry_points
            .extend(invitation.entry_points.iter().cloned());
        reply.entry_points.truncate(MAX_ENTRY_POINTS);
        reply
    }

    /// Dial everyone `ticket` names: for a ticket sent back by someone who cannot get in.
    pub async fn reach(&self, ticket: &Ticket) {
        self.control.reach(entry_points(ticket)).await;
    }

    pub async fn create_meeting(&self) {
        self.control.create_meeting().await;
    }

    pub async fn join(&self, entry_points: Vec<Peer>) {
        self.control.join(entry_points).await;
    }

    /// The handle on the running node: its status, and the same orders as above.
    #[must_use]
    pub const fn control(&self) -> &Controller {
        &self.control
    }

    /// The engine's door for video, with the node's status: what a
    /// [`Pictures`](crate::Pictures) is made of. There is one; `None` once it is taken.
    pub fn video(&mut self) -> Option<(VideoPort, watch::Receiver<Status>)> {
        let port = self.video.take()?;
        Some((port, self.control.status()))
    }

    /// Offer these sizes of the camera from now on, in place of those offered before:
    /// none, to offer no camera. The plan that follows lists them; a size that is
    /// offered still keeps what the plan calls it.
    pub async fn offer_cameras(&self, cameras: Vec<Offer>) {
        let mut tracks = vec![microphone()];
        tracks.extend(cameras.into_iter().map(Offer::track));
        self.control.set_tracks(tracks).await;
    }

    /// Leave the meeting, and wait until the node may be stopped: see
    /// [`Controller::leave`].
    pub async fn leave(&self) {
        self.control.leave().await;
    }

    /// Stop the node: close its endpoint and every connection.
    pub async fn stop(&self) {
        self.control.stop().await;
    }
}

/// `bound` as others can dial it: an address bound to every interface becomes the
/// address this machine sends from towards the internet. `None` if it has no such route.
fn reachable_form(bound: SocketAddr) -> Option<SocketAddr> {
    if !bound.ip().is_unspecified() {
        return Some(bound);
    }
    // Connecting a UDP socket sends nothing; it only makes the system choose a route.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip: IpAddr = probe.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then(|| SocketAddr::new(ip, bound.port()))
}

/// The members a ticket says to connect to first.
#[must_use]
pub fn entry_points(ticket: &Ticket) -> Vec<Peer> {
    ticket
        .entry_points
        .iter()
        .map(|entry| Peer {
            key: entry.key,
            addresses: entry.addresses.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_is_offered_whole_halved_and_quartered_as_far_as_it_divides() {
        let said = |width, height| -> Vec<(String, u32, u32, u32)> {
            Offer::sizes_of(width, height, 30)
                .into_iter()
                .map(|offer| {
                    let name = String::from_utf8(offer.name).unwrap_or_default();
                    (
                        name,
                        offer.shape.width,
                        offer.shape.height,
                        offer.shape.bitrate,
                    )
                })
                .collect()
        };
        assert_eq!(
            said(1280, 720),
            [
                (String::from("720p"), 1280, 720, 1_500_000),
                (String::from("360p"), 640, 360, 500_000),
                (String::from("180p"), 320, 180, 150_000),
            ]
        );
        // Nothing under 90 high, and nothing that would not come out even.
        assert_eq!(said(320, 180).len(), 2);
        assert_eq!(said(642, 362).len(), 1);
        assert_eq!(said(641, 361), []);
    }
}
