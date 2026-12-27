//! What the words of `diddy-rtc` mean to LiveKit.

use diddy_rtc::media::{Demand, PublishOptions, SendLayer, StreamKind};
use diddy_rtc::view::Undecryptable;
use livekit::DisconnectReason;
use livekit::e2ee::key_provider::{KeyDerivationAlgorithm, KeyProvider, KeyProviderOptions};
use livekit::e2ee::{E2eeOptions, EncryptionType};
use livekit::options::{
    AudioEncoding, TrackPublishOptions, VideoCodec, VideoEncoding, audio,
    compute_appropriate_encoding,
};
use livekit::prelude::{RoomOptions, TrackKind, TrackSource};
use livekit::webrtc::native::frame_cryptor::EncryptionState;
use livekit::webrtc::stats::RtcStats;
use matrix_sdk::ruma::serde::Base64;
use matrix_sdk::ruma::serde::base64::UrlSafe;
use serde_json::Value;

/// More than any picture has. A server gives the largest one it has to whoever asks for that.
const LARGEST: u32 = 16_384;

/// How MatrixRTC encrypts media (PROTOCOL.md 3.6). LiveKit's defaults are for passphrases and
/// nobody else could decrypt what they give.
pub fn key_options() -> KeyProviderOptions {
    KeyProviderOptions {
        key_derivation_algorithm: KeyDerivationAlgorithm::HKDF,
        ratchet_salt: b"LKFrameEncryptionKey".to_vec(),
        // Every index that fits the byte at the end of a frame.
        key_ring_size: 256,
        // Keys are replaced and never ratcheted. Trying would cost a lot for each frame, and could
        // put an old key back over a new one.
        ratchet_window_size: 0,
        // A frame that cannot be decrypted says nothing about the next.
        failure_tolerance: -1,
    }
}

/// `keys`: with them nothing is sent that is not encrypted. That cannot be changed later.
pub fn room_options(keys: Option<KeyProvider>) -> RoomOptions {
    let mut options = RoomOptions::default();
    // Only what somebody watches or hears is downloaded.
    options.auto_subscribe = false;
    // Only the sizes that somebody receives are encoded, and we learn when nobody does.
    options.dynacast = true;
    // We try again ourselves, as this cannot be interrupted.
    options.join_retries = 0;
    options.encryption = keys.map(|key_provider| E2eeOptions {
        encryption_type: EncryptionType::Gcm,
        key_provider,
    });
    options
}

/// `None` for what is not part of a call, or says to be something it is not.
pub fn kind_of(source: TrackSource, carries: TrackKind) -> Option<StreamKind> {
    let kind = match source {
        TrackSource::Microphone => StreamKind::Microphone,
        TrackSource::Camera => StreamKind::Camera,
        TrackSource::Screenshare => StreamKind::ScreenShare,
        TrackSource::ScreenshareAudio => StreamKind::ScreenShareAudio,
        TrackSource::Unknown => return None,
    };
    (kind.is_video() == (carries == TrackKind::Video)).then_some(kind)
}

fn source_of(kind: StreamKind) -> TrackSource {
    match kind {
        StreamKind::Microphone => TrackSource::Microphone,
        StreamKind::Camera => TrackSource::Camera,
        StreamKind::ScreenShare => TrackSource::Screenshare,
        StreamKind::ScreenShareAudio => TrackSource::ScreenshareAudio,
    }
}

/// How many channels we send. The system's sound is stereo.
pub fn channels(kind: StreamKind) -> u32 {
    match kind {
        StreamKind::ScreenShareAudio => 2,
        _ => 1,
    }
}

/// What is wanted of a stream nobody has asked about.
pub fn first_demand(kind: StreamKind) -> Demand {
    match kind {
        StreamKind::Microphone => Demand::Full,
        // Ready for whoever looks at it: only a track that is there can be asked for pictures.
        StreamKind::Camera => Demand::Paused,
        StreamKind::ScreenShare | StreamKind::ScreenShareAudio => Demand::Off,
    }
}

/// Whether a stream may be received at all. In an encrypted call LiveKit would play one that is
/// not encrypted as if nothing were wrong; the other way round it would play noise.
pub fn may_receive(call_encrypted: bool, stream_encrypted: bool) -> bool {
    call_encrypted == stream_encrypted
}

/// What to ask of the server for a stream we are subscribed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    pub enabled: bool,
    /// The server picks the smallest encoding that fills this. Asking for a size and not for one
    /// of LiveKit's three qualities, as those only exist for streams with several encodings.
    pub size: Option<(u32, u32)>,
}

pub fn quality(kind: StreamKind, demand: Demand) -> Quality {
    let size = match demand {
        Demand::Off | Demand::Paused => {
            return Quality {
                enabled: false,
                size: None,
            };
        }
        Demand::Full => (LARGEST, LARGEST),
        // Without a size the server would send the smallest encoding.
        Demand::Size { width, height } => (width.clamp(1, LARGEST), height.clamp(1, LARGEST)),
    };
    Quality {
        enabled: true,
        size: kind.is_video().then_some(size),
    }
}

/// `None` for a picture without a size.
pub fn track_options(options: &PublishOptions) -> Option<TrackPublishOptions> {
    let source = source_of(options.kind);
    let mut track = TrackPublishOptions {
        source,
        // Browsers cannot decrypt AV1, and the others are not encoded everywhere we run.
        video_codec: VideoCodec::VP8,
        simulcast: options.simulcast,
        ..TrackPublishOptions::default()
    };
    if options.kind.is_video() {
        let (width, height) = options.size;
        if width == 0 || height == 0 {
            return None;
        }
        // LiveKit takes both limits or none.
        if options.max_bitrate_bps.is_some() || options.max_framerate.is_some() {
            let usual = compute_appropriate_encoding(
                source == TrackSource::Screenshare,
                width,
                height,
                track.video_codec,
            );
            track.video_encoding = Some(VideoEncoding {
                max_bitrate: options.max_bitrate_bps.unwrap_or(usual.max_bitrate),
                max_framerate: options.max_framerate.map_or(usual.max_framerate, f64::from),
            });
        }
    } else {
        let usual = if channels(options.kind) == 2 {
            audio::MUSIC_STEREO
        } else {
            audio::MUSIC
        };
        track.audio_encoding = Some(AudioEncoding {
            max_bitrate: options
                .max_bitrate_bps
                .unwrap_or(usual.encoding.max_bitrate),
        });
        // It sends less in silence, which it also finds in quiet music.
        track.dtx = options.kind == StreamKind::Microphone;
    }
    Some(track)
}

/// Whether the server wants each of the sizes that a track is encoded in.
pub fn layers(stats: &[RtcStats]) -> Vec<SendLayer> {
    stats
        .iter()
        .filter_map(|stat| match stat {
            RtcStats::OutboundRtp(sent) => Some(SendLayer {
                active: sent.outbound.active,
            }),
            _ => None,
        })
        .collect()
}

/// What a change of the state of a decryptor says about whom it belongs to. `None`: nothing.
pub fn decrypting(state: EncryptionState) -> Option<Option<Undecryptable>> {
    match state {
        EncryptionState::Ok | EncryptionState::KeyRatcheted => Some(None),
        EncryptionState::MissingKey => Some(Some(Undecryptable::MissingKey)),
        EncryptionState::DecryptionFailed => Some(Some(Undecryptable::BadKey)),
        EncryptionState::New
        | EncryptionState::EncryptionFailed
        | EncryptionState::InternalError => None,
    }
}

/// Whether connecting failed because of what the server answered. `error` is what LiveKit's
/// client says, whose types it keeps to itself.
pub fn answered(error: &str) -> bool {
    ["client error", "server error", "handshake error"]
        .iter()
        .any(|start| error.starts_with(start))
}

/// Whether trying once more may help: not after a 4xx.
pub fn worth_another_try(error: &str) -> bool {
    !error.starts_with("client error")
}

/// Whether the server ended the connection on purpose, so that it would do so again.
pub fn turned_away(reason: DisconnectReason) -> bool {
    matches!(
        reason,
        DisconnectReason::DuplicateIdentity
            | DisconnectReason::ParticipantRemoved
            | DisconnectReason::JoinFailure
            | DisconnectReason::UserRejected
    )
}

/// A reason for the log and the status line, without the pages some servers answer with.
pub fn short(reason: &str) -> String {
    const LONGEST: usize = 200;
    let line = reason.lines().next().unwrap_or_default();
    line.chars().take(LONGEST).collect()
}

/// Whom a token is for. Only to notice a mistake: the signature is not checked.
pub fn subject(jwt: &str) -> Option<String> {
    let claims = jwt.split('.').nth(1)?;
    let claims = Base64::<UrlSafe>::parse(claims).ok()?;
    let claims: Value = serde_json::from_slice(claims.as_bytes()).ok()?;
    Some(claims.get("sub")?.as_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use livekit::webrtc::native::frame_cryptor as fc;
    use livekit::webrtc::stats::{OutboundRtpStats, dictionaries::OutboundRtpStreamStats};

    use super::*;
    use StreamKind::{Camera, Microphone, ScreenShare, ScreenShareAudio};

    const KINDS: [StreamKind; 4] = [Microphone, Camera, ScreenShare, ScreenShareAudio];

    #[test]
    fn media_is_encrypted_as_matrixrtc_says() {
        let options = key_options();
        assert!(matches!(
            options.key_derivation_algorithm,
            KeyDerivationAlgorithm::HKDF
        ));
        assert_eq!(options.ratchet_salt, b"LKFrameEncryptionKey");
        assert_eq!(options.key_ring_size, 256);
        assert_eq!(options.ratchet_window_size, 0);
        assert_eq!(options.failure_tolerance, -1);
    }

    /// libwebrtc's own cryptor with our options, as LiveKit hands them on.
    fn cryptor(key: Vec<u8>, index: i32) -> fc::DataPacketCryptor {
        let options = key_options();
        let keys = fc::KeyProvider::new(fc::KeyProviderOptions {
            shared_key: false,
            ratchet_window_size: options.ratchet_window_size,
            ratchet_salt: options.ratchet_salt,
            failure_tolerance: options.failure_tolerance,
            key_ring_size: options.key_ring_size,
            key_derivation_algorithm: options.key_derivation_algorithm,
        });
        assert!(keys.set_key("mia".into(), index, key));
        fc::DataPacketCryptor::new(fc::EncryptionAlgorithm::AesGcm, keys)
    }

    /// PROTOCOL.md 12.2 and 12.3, without the clear header, which only frames have. The ciphertext
    /// is WebCrypto's.
    #[test]
    fn libwebrtc_decrypts_what_another_implementation_encrypted() {
        let ciphertexts: [(u8, &[u8]); 2] = [
            (
                32,
                b"\x6b\xec\x14\xd9\x97\x05\x78\xb9\xd3\x59\xa6\xb7\xe0\xbf\xd8\x61\xbb\x26\x22\x74\xbc\x14\xec\xa4\x54\x6e\x49\xf9",
            ),
            (
                16,
                b"\xac\x76\xb1\x03\x9a\x49\x7c\x86\xb1\xd4\x63\x10\xa0\x42\xdb\xa7\xa2\x01\x19\xc9\x22\x04\x7c\x40\x7f\x0b\xf6\xf1",
            ),
        ];
        for (length, data) in ciphertexts {
            // The last index checks the size of the ring: in a smaller one it would be missing.
            for index in [0, 200, 255] {
                let packet = fc::EncryptedPacket {
                    data: data.to_vec(),
                    iv: vec![0x11, 0x22, 0x33, 0x44, 0, 0, 0x09, 0x60, 0, 0, 0x09, 0x5b],
                    key_index: index,
                };
                let plain = cryptor((0..length).collect(), index as i32)
                    .decrypt("mia", &packet)
                    .unwrap();
                assert_eq!(plain, b"opus payload");
            }
        }
    }

    #[test]
    fn a_key_opens_only_what_it_encrypted() {
        let packet = cryptor(vec![1; 32], 7).encrypt("mia", 7, b"hello").unwrap();
        assert_eq!(
            cryptor(vec![1; 32], 7).decrypt("mia", &packet).unwrap(),
            b"hello"
        );
        assert!(cryptor(vec![2; 32], 7).decrypt("mia", &packet).is_err());
        assert!(cryptor(vec![1; 32], 8).decrypt("mia", &packet).is_err());
        assert!(cryptor(vec![1; 32], 7).decrypt("tom", &packet).is_err());
    }

    #[test]
    fn an_encrypted_call_is_encrypted_from_the_start_and_downloads_nothing_by_itself() {
        let options = room_options(Some(KeyProvider::new(key_options())));
        assert!(!options.auto_subscribe);
        assert!(options.dynacast);
        let encryption = options.encryption.unwrap();
        assert_eq!(encryption.encryption_type, EncryptionType::Gcm);
        assert!(room_options(None).encryption.is_none());
    }

    #[test]
    fn every_kind_is_found_again_by_its_source() {
        for kind in KINDS {
            let (right, wrong) = if kind.is_video() {
                (TrackKind::Video, TrackKind::Audio)
            } else {
                (TrackKind::Audio, TrackKind::Video)
            };
            assert_eq!(kind_of(source_of(kind), right), Some(kind));
            assert_eq!(kind_of(source_of(kind), wrong), None);
        }
        assert_eq!(kind_of(TrackSource::Unknown, TrackKind::Audio), None);
    }

    #[test]
    fn only_voices_are_received_without_asking() {
        assert_eq!(first_demand(Microphone), Demand::Full);
        assert_eq!(first_demand(Camera), Demand::Paused);
        for kind in [ScreenShare, ScreenShareAudio] {
            assert_eq!(first_demand(kind), Demand::Off);
        }
    }

    #[test]
    fn a_stream_is_as_encrypted_as_its_call_or_not_received() {
        assert!(may_receive(true, true) && may_receive(false, false));
        assert!(!may_receive(true, false), "it would be heard in the clear");
        assert!(!may_receive(false, true), "it would be noise");
    }

    #[test]
    fn demand_becomes_a_size() {
        let paused = Quality {
            enabled: false,
            size: None,
        };
        let sized = |size| Quality {
            enabled: true,
            size: Some(size),
        };
        assert_eq!(quality(Camera, Demand::Off), paused);
        assert_eq!(quality(Camera, Demand::Paused), paused);
        assert_eq!(quality(Camera, Demand::Full), sized((LARGEST, LARGEST)));
        let asks = |width, height| quality(Camera, Demand::Size { width, height });
        assert_eq!(asks(320, 180), sized((320, 180)));
        assert_eq!(asks(0, 0), sized((1, 1)), "the smallest, but some");
        assert_eq!(asks(u32::MAX, 10), sized((LARGEST, 10)));
        let sound = Quality {
            enabled: true,
            size: None,
        };
        assert_eq!(quality(Microphone, Demand::Full), sound);
    }

    #[test]
    fn a_share_keeps_its_limits_and_is_encoded_once() {
        let share = track_options(&PublishOptions {
            max_bitrate_bps: Some(7_000_000),
            max_framerate: Some(15),
            ..PublishOptions::video(ScreenShare, (2560, 1440), false)
        })
        .unwrap();
        assert_eq!(share.source, TrackSource::Screenshare);
        assert_eq!(share.video_codec, VideoCodec::VP8);
        assert!(!share.simulcast);
        let encoding = share.video_encoding.unwrap();
        assert_eq!(
            (encoding.max_bitrate, encoding.max_framerate),
            (7_000_000, 15.)
        );
    }

    #[test]
    fn a_limit_that_is_missing_is_the_usual_one() {
        let camera = PublishOptions::video(Camera, (640, 480), true);
        let plain = track_options(&camera).unwrap();
        assert!(plain.simulcast && plain.video_encoding.is_none());
        let slow = track_options(&PublishOptions {
            max_framerate: Some(5),
            ..camera
        })
        .unwrap()
        .video_encoding
        .unwrap();
        assert_eq!(slow.max_framerate, 5.);
        assert!(slow.max_bitrate > 0);
        let empty = PublishOptions::video(Camera, (0, 480), true);
        assert!(track_options(&empty).is_none());
    }

    #[test]
    fn music_gets_more_than_a_voice() {
        let options = |kind| track_options(&PublishOptions::audio(kind)).unwrap();
        let (voice, music) = (options(Microphone), options(ScreenShareAudio));
        assert!(voice.dtx && !music.dtx);
        let bitrate = |options: TrackPublishOptions| options.audio_encoding.unwrap().max_bitrate;
        assert!(bitrate(music) > bitrate(voice));
        assert_eq!((channels(Microphone), channels(ScreenShareAudio)), (1, 2));
    }

    #[test]
    fn each_size_that_is_sent_says_whether_it_is_wanted() {
        let sent = |active| {
            RtcStats::OutboundRtp(OutboundRtpStats {
                outbound: OutboundRtpStreamStats {
                    active,
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        let other = RtcStats::Codec(Default::default());
        assert_eq!(
            layers(&[other, sent(true), sent(false)]),
            [SendLayer { active: true }, SendLayer { active: false }]
        );
    }

    #[test]
    fn only_a_change_that_says_something_is_reported() {
        assert_eq!(decrypting(EncryptionState::Ok), Some(None));
        assert_eq!(
            decrypting(EncryptionState::MissingKey),
            Some(Some(Undecryptable::MissingKey))
        );
        assert_eq!(
            decrypting(EncryptionState::DecryptionFailed),
            Some(Some(Undecryptable::BadKey))
        );
        assert_eq!(decrypting(EncryptionState::New), None);
    }

    #[test]
    fn a_server_that_said_no_was_reached() {
        for (error, reached, again) in [
            (
                "client error: 401 Unauthorized - no permissions",
                true,
                false,
            ),
            ("server error: 503 Service Unavailable - ", true, true),
            ("handshake error: 502 Bad Gateway", true, true),
            ("transport connection error: refused", false, true),
            ("signal connection timed out", false, true),
        ] {
            assert_eq!(answered(error), reached, "{error}");
            assert_eq!(worth_another_try(error), again, "{error}");
        }
        assert!(turned_away(DisconnectReason::DuplicateIdentity));
        assert!(!turned_away(DisconnectReason::ServerShutdown));
    }

    #[test]
    fn a_reason_is_one_short_line() {
        assert_eq!(short("no\n<html>"), "no");
        assert_eq!(short(&"ü".repeat(900)).chars().count(), 200);
        assert_eq!(short(""), "");
    }

    #[test]
    fn a_token_names_whom_it_is_for() {
        // {"sub":"@mia:example.com:PHONE?>"}, which needs the URL-safe alphabet.
        let claims = Base64::<UrlSafe, _>::new(br#"{"sub":"@mia:example.com:PHONE?>"}"#.to_vec());
        let jwt = format!("e30.{}.c2ln", claims.encode());
        assert_eq!(subject(&jwt).as_deref(), Some("@mia:example.com:PHONE?>"));
        for broken in [
            "",
            "e30",
            "e30.%%.x",
            "e30.e30.x",
            "e30.W10.x",
            "a.eyJzdWIiOjF9.b",
        ] {
            assert_eq!(subject(broken), None, "{broken}");
        }
    }
}
