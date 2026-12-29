//! The driver thread: one RDP connection on its own current-thread tokio
//! runtime. All network, login and decoding work happens here (INV-1).
//!
//! The library keeps the screen as RGBA and draws the pointer into it. A
//! picture goes out when something changed, at most `max_fps` a second; an
//! unread one is replaced by the newer one.

use std::net::{Ipv4Addr, SocketAddr};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use core_pipeline::SoundSink;
use crossbeam::channel::{bounded, Receiver, Sender, TrySendError};
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    AudioPlaybackMode, BitmapConfig, ClientConnector, Config, ConnectionOutcome, ConnectionResult,
    ConnectorError, ConnectorErrorExt as _, ConnectorResult, Credentials, DesktopSize, Sequence,
    Written,
};
use ironrdp_core::{MonotonicInstant, WriteBuf};
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType, RdpVersion};
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::MousePdu;
use ironrdp_pdu::rdp::capability_sets::{
    client_codecs_capabilities, InputFlags, MajorPlatformType, RailSupportLevel,
};
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput, GracefulDisconnectReason};
use ironrdp_tokio::{
    split_tokio_framed, Framed, FramedRead, FramedWrite as _, NetworkClient, TokioFramed,
};
use log::{debug, info, warn};
use remote_input::{ConnectionGuard, RemoteInput};
use tokio::io::{AsyncWriteExt as _, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tokio_rustls::client::TlsStream;

use crate::certificate::{check, no_answer, secure};
use crate::devices::DeviceChannel;
use crate::error::{describe, during_login, from_connector, from_error_info, from_io, EndReason, Phase, RdpError};
use crate::input::{Batch, Translator};
use crate::sound::SoundChannel;
use crate::{arrow, Frame, RdpErrorHandle, RdpTarget};

/// The largest desktop side of the protocol.
const MAX_SIDE: u16 = 8192;
/// Until the connection is encrypted.
const SECURE_TIMEOUT: Duration = Duration::from_secs(10);
/// The login, and the same again when the server changes the desktop. A slow
/// machine takes a while to build one.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// A server that takes no data for this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// The releases and the goodbye together. Dropping the provider waits a
/// little longer than this.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(200);

type Reader = TokioFramed<ReadHalf<TlsStream<TcpStream>>>;
type Writer = TokioFramed<WriteHalf<TlsStream<TcpStream>>>;

/// The runtime of one connection.
pub(crate) fn runtime() -> Result<Runtime, RdpError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .map_err(|e| RdpError::Protocol(format!("could not start the RDP runtime: {e}")))
}

/// The driver thread and the signal it gives once its socket is closed.
pub(crate) type Driver = (JoinHandle<()>, Receiver<()>);

/// Start the driver. There is no thread when the system would not start one.
pub(crate) fn spawn(
    target: RdpTarget,
    sound: Option<SoundSink>,
    stop: watch::Receiver<bool>,
    error: RdpErrorHandle,
) -> (Receiver<Frame>, Option<Driver>) {
    let (tx, rx) = bounded(1);
    let (done_tx, done_rx) = bounded(1);
    // The driver takes an unread picture back out to replace it.
    let frames = Frames { tx, rx: rx.clone() };
    let thread_error = error.clone();
    let spawned = std::thread::Builder::new()
        .name("rdp-driver".to_string())
        .spawn(move || {
            let address = format!("{}:{}", target.host, target.port);
            let result = runtime().and_then(|runtime| {
                let result = runtime.block_on(run(target, sound, &frames, stop));
                // A name lookup may still be running; do not wait for it.
                runtime.shutdown_background();
                result
            });
            match result {
                Ok(()) => debug!("RDP session with {address} closed"),
                Err(e) => {
                    warn!("RDP session with {address} ended: {e}");
                    thread_error.record(e);
                }
            }
            // Only now, so that the end of the stream comes with its reason.
            drop(frames);
            let _ = done_tx.send(());
        });
    match spawned {
        Ok(thread) => (rx, Some((thread, done_rx))),
        Err(e) => {
            error.record(RdpError::Protocol(format!("could not start the RDP thread: {e}")));
            (rx, None)
        }
    }
}

/// The way to the provider: one picture, the newest.
struct Frames {
    tx: Sender<Frame>,
    rx: Receiver<Frame>,
}

impl Frames {
    fn send(&self, mut frame: Frame) {
        while let Err(TrySendError::Full(unread)) = self.tx.try_send(frame) {
            frame = unread;
            let _ = self.rx.try_recv();
        }
    }
}

/// A connector that knows nothing about the user, for the part of the
/// connection that is not encrypted or not trusted yet.
pub(crate) fn anonymous_connector(width: u16, height: u16) -> ClientConnector {
    // The size limits of the protocol; an odd width is not allowed.
    let desktop_size = DesktopSize {
        width: width.clamp(200, MAX_SIDE) & !1,
        height: height.clamp(200, MAX_SIDE),
    };
    #[expect(deprecated, reason = "the field has no default; audio_playback_mode decides")]
    let config = Config {
        desktop_size,
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // Both run inside TLS; the server picks CredSSP when it can. Plain
        // RDP security is never offered.
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: String::new(),
            password: String::new(),
        },
        domain: None,
        client_build: 0,
        client_name: "pouncelot".to_string(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        // 0 leaves the choice to the machine.
        keyboard_layout: 0,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: 32,
            codecs: client_codecs_capabilities(&[]).unwrap_or_default(),
            drawing_orders: false,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: MajorPlatformType::UNSPECIFIED,
        hardware_id: None,
        request_data: None,
        // Without CredSSP this is what makes the machine use the password.
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: Some(AudioPlaybackMode::Disabled),
        // Nothing switched off: this is made for a local network.
        performance_flags: PerformanceFlags::ENABLE_FONT_SMOOTHING
            | PerformanceFlags::ENABLE_DESKTOP_COMPOSITION,
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        dynamic_time_zone: None,
        compression_type: Some(CompressionType::K64),
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
        rdp_version: RdpVersion::V5_PLUS,
    };
    ClientConnector::new(config, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
}

/// Set up the sound sink. With one, the audio is played on this machine,
/// the `rdpsnd` static channel is announced, and the `rdpdr` device
/// channel is announced beside it — Windows sends nothing on the sound
/// channel without it ([MS-RDPEA] Appendix A). Without one, nothing about
/// the connector changes.
fn add_sound(connector: &mut ClientConnector, sink: Option<SoundSink>) {
    let Some(sink) = sink else {
        return;
    };
    connector.config.audio_playback_mode = Some(AudioPlaybackMode::Client);
    connector.attach_static_channel(SoundChannel::new(sink));
    // The neutral client name the connection already sends.
    connector.attach_static_channel(DeviceChannel::new(connector.config.client_name.clone()));
}

/// NTLM needs no other server. Refusing keeps a Kerberos lookup from ever
/// leaving for the network.
struct NoOtherServers;

impl NetworkClient for NoOtherServers {
    async fn send(&mut self, _request: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        Err(ConnectorError::general("no other server may be asked during the login"))
    }
}

/// Resolves when the provider is dropped.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    // An error means that the provider is gone, too.
    let _ = stop.wait_for(|stop| *stop).await;
}

/// `Ok` when the provider stopped the session, otherwise why it ended.
async fn run(
    target: RdpTarget,
    sound: Option<SoundSink>,
    frames: &Frames,
    mut stop: watch::Receiver<bool>,
) -> Result<(), RdpError> {
    let max_fps = target.max_fps;
    let input = target.input.clone();
    let (reader, writer, connection) = tokio::select! {
        biased;
        () = stopped(&mut stop) => return Ok(()),
        result = log_in(target, sound) => result?,
    };
    let mut session = Session::new(reader, writer, connection, max_fps)?;

    // The guard closes the slot however the session ends.
    let mut _guard = None;
    if let Some((slot, gen)) = input {
        if session.takes_input {
            session.translator = Some(Translator::new(slot.clone(), gen, session.size()));
            // Before going online, so that these come first.
            session.release_all().await?;
            session.input = slot.go_online(gen);
            _guard = Some(ConnectionGuard::new(slot, gen));
        } else {
            warn!("the RDP server takes no fast-path input; this source stays view-only");
        }
    }
    session.place_pointer()?;

    let result = session.stream(frames, &mut stop).await;
    session.close().await;
    result
}

/// Connect, check the certificate, and only then log in.
async fn log_in(
    target: RdpTarget,
    sound: Option<SoundSink>,
) -> Result<(Reader, Writer, ConnectionResult), RdpError> {
    let connector = anonymous_connector(target.width, target.height);
    let (secured, mut connector) =
        tokio::time::timeout(SECURE_TIMEOUT, secure(&target.host, target.port, connector))
            .await
            .unwrap_or_else(|_| Err(no_answer(&target.host, target.port, SECURE_TIMEOUT)))?;
    check(&secured.fingerprint, target.certificate.as_deref())?;
    add_sound(&mut connector, sound);

    // The library takes plain strings and keeps them for the login.
    connector.config.credentials = Credentials::UsernamePassword {
        username: target.user,
        password: target.password.expose().to_string(),
    };
    connector.config.domain = target.domain.filter(|domain| !domain.is_empty());

    let mut framed = TokioFramed::new(secured.stream);
    let mut no_other_servers = NoOtherServers;
    let login = ironrdp_tokio::connect_finalize(
        secured.upgraded,
        connector,
        &mut framed,
        &mut no_other_servers,
        target.host.as_str().into(),
        secured.public_key,
        // None is NTLM.
        None,
    );
    let outcome = tokio::time::timeout(LOGIN_TIMEOUT, login)
        .await
        .map_err(|_| RdpError::LoginBrokeOff("it took too long".to_string()))?
        .map_err(|e| during_login(from_connector(&e, Phase::Login)))?;
    match outcome {
        ConnectionOutcome::Connected(connection) => {
            let (reader, writer) = split_tokio_framed(framed);
            Ok((reader, writer, connection))
        }
        ConnectionOutcome::Redirected(_) => Err(redirected()),
    }
}

fn redirected() -> RdpError {
    RdpError::Unsupported("the server sends its users on to another machine".to_string())
}

fn from_session(error: ironrdp_session::SessionError) -> RdpError {
    RdpError::Protocol(describe(&error))
}

/// The ids of the two static channels the session answers itself: the
/// sound channel and the device channel. A broken or oversize frame on
/// either is dropped instead of ending the session. A channel id of 0
/// means no channel, so it never lands here.
#[derive(Debug, Default)]
struct ChannelPair {
    sound: Option<u16>,
    device: Option<u16>,
}

/// Which of the session's two channels a frame is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelKind {
    Sound,
    Device,
}

impl ChannelKind {
    /// The prefix its log lines carry.
    fn prefix(self) -> &'static str {
        match self {
            ChannelKind::Sound => "RDP sound:",
            ChannelKind::Device => "RDP device channel:",
        }
    }
}

impl ChannelPair {
    /// Which of the two channels an MCS send data indication names, if
    /// one of the two.
    fn which(&self, pdu: &[u8]) -> Option<ChannelKind> {
        ironrdp_pdu::mcs::decode_send_data_indication(pdu).ok().and_then(|ctx| {
            if Some(ctx.channel_id) == self.sound {
                Some(ChannelKind::Sound)
            } else if Some(ctx.channel_id) == self.device {
                Some(ChannelKind::Device)
            } else {
                None
            }
        })
    }
}

/// A fault on one of the session's channels is warned about once per
/// channel per session, not once per broken frame; the frame itself is
/// still dropped.
#[derive(Debug, Default)]
struct ChannelFault {
    sound_warned: bool,
    device_warned: bool,
}

impl ChannelFault {
    fn warn_once(&mut self, channel: ChannelKind, error: &ironrdp_session::SessionError) {
        let warned = match channel {
            ChannelKind::Sound => &mut self.sound_warned,
            ChannelKind::Device => &mut self.device_warned,
        };
        if *warned {
            return;
        }
        *warned = true;
        warn!(
            "{} ignoring a broken message; the session goes on: {}",
            channel.prefix(),
            describe(error)
        );
    }
}

/// The session's answer to one server PDU.
///
/// `ActiveStage::process` fails on a broken or oversize chunk on a static
/// channel, and an error there ends the session. That is right for every
/// channel but the sound and device ones: a fault in either stream must
/// never end a session. So a failure on a frame that names one of the two
/// channels is warned about once and dropped; every other error is
/// returned as before.
fn process_server_pdu(
    stage: &mut ActiveStage,
    image: &mut DecodedImage,
    channels: &ChannelPair,
    channel_fault: &mut ChannelFault,
    action: ironrdp_pdu::Action,
    pdu: &[u8],
    received_at: Option<MonotonicInstant>,
) -> Result<Vec<ActiveStageOutput>, RdpError> {
    match stage.process(image, action, pdu, received_at) {
        Ok(outputs) => Ok(outputs),
        Err(error) => {
            if let ironrdp_pdu::Action::X224 = action {
                if let Some(channel) = channels.which(pdu) {
                    channel_fault.warn_once(channel, &error);
                    return Ok(Vec::new());
                }
            }
            Err(from_session(error))
        }
    }
}

/// What one step of the reactivation read produced.
#[derive(Debug)]
enum ReactivateStep {
    /// The activation sequence took the PDU; the `Written` says what the
    /// sequence wants sent back.
    Sequence(Written),
    /// A sound or device PDU went to the stage instead of the sequence.
    Channel(Vec<ActiveStageOutput>),
}

/// The reactivation took too long.
fn no_desktop() -> RdpError {
    RdpError::ConnectionLost("the desktop did not come back".to_string())
}

/// One step of the reactivation read: what `single_sequence_step_read`
/// does, with one difference. A PDU that is an MCS send data indication
/// on the sound or device channel is not activation traffic: the stage
/// answers it and the sequence never sees it, so a wave or a device
/// message arriving while the desktop is set up again cannot end the
/// session. With neither channel the behaviour is exactly the library's.
async fn reactivation_step_read<S>(
    framed: &mut Framed<S>,
    sequence: &mut dyn Sequence,
    stage: &mut ActiveStage,
    image: &mut DecodedImage,
    channels: &ChannelPair,
    channel_fault: &mut ChannelFault,
    buf: &mut WriteBuf,
    deadline: tokio::time::Instant,
) -> Result<ReactivateStep, RdpError>
where
    S: FramedRead,
{
    buf.clear();

    let Some(next_pdu_hint) = sequence.next_pdu_hint() else {
        let written = sequence
            .step_no_input(buf)
            .map_err(|e| from_connector(&e, Phase::Login))?;
        return Ok(ReactivateStep::Sequence(written));
    };

    let pdu = framed
        .read_by_hint(next_pdu_hint)
        .await
        .map_err(|e| {
            from_connector(
                &ironrdp_connector::custom_err!("read frame by hint", e),
                Phase::Login,
            )
        })?;

    // The check `process_server_pdu` makes: a send data indication on one
    // of the session's channels is not activation traffic, so the sequence
    // must not see it.
    if channels.which(&pdu).is_some() {
        // The caller's timeout only ends a read that waits, and a frame
        // that is already there never does.
        if tokio::time::Instant::now() >= deadline {
            return Err(no_desktop());
        }
        let outputs = process_server_pdu(
            stage,
            image,
            channels,
            channel_fault,
            ironrdp_pdu::Action::X224,
            &pdu,
            framed.last_read_at(),
        )?;
        return Ok(ReactivateStep::Channel(outputs));
    }

    let written = sequence
        .step(&pdu, framed.last_read_at(), buf)
        .map_err(|e| from_connector(&e, Phase::Login))?;
    Ok(ReactivateStep::Sequence(written))
}

/// What woke the session up.
enum Event {
    Server(std::io::Result<(ironrdp_pdu::Action, Vec<u8>)>),
    Input(Option<RemoteInput>),
    FrameDue,
}

/// A logged-in connection.
struct Session {
    reader: Reader,
    writer: Writer,
    stage: ActiveStage,
    image: DecodedImage,
    activation: ironrdp_connector::connection_activation::ConnectionActivationFactory,
    arrow: Vec<u8>,
    takes_input: bool,
    translator: Option<Translator>,
    input: Option<mpsc::Receiver<RemoteInput>>,
    /// Shortest time between two pictures.
    interval: Duration,
    /// Something changed since the last picture.
    dirty: bool,
    /// The server has drawn something; before that the image is only black.
    drawn: bool,
    /// The sound and device channel ids, remembered at login; None when
    /// sound is off.
    channels: ChannelPair,
    /// A fault on one of the two channels is warned about once per
    /// channel per session.
    channel_fault: ChannelFault,
}

/// A black screen of the server's size. The library takes up to 32766 on each
/// side, which is 4 GB.
fn black(width: u16, height: u16) -> Result<DecodedImage, RdpError> {
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(RdpError::Unsupported(format!("a desktop of {width}x{height}")));
    }
    Ok(DecodedImage::new(PixelFormat::RgbA32, width, height))
}

impl Session {
    fn new(
        reader: Reader,
        writer: Writer,
        connection: ConnectionResult,
        max_fps: u32,
    ) -> Result<Self, RdpError> {
        let DesktopSize { width, height } = connection.desktop_size;
        info!("RDP desktop is {width}x{height}");
        // The ids have to be read before the set moves into the stage. A
        // channel id of 0 means no channel, so it is filtered out here.
        let channels = ChannelPair {
            sound: connection
                .static_channels
                .get_channel_id_by_type::<SoundChannel>()
                .filter(|&id| id != 0),
            device: connection
                .static_channels
                .get_channel_id_by_type::<DeviceChannel>()
                .filter(|&id| id != 0),
        };
        // Sound is on: say how far the two channels got, once per
        // connection; a machine with no sound must be explainable from
        // the log. The client name and the host stay out of these lines.
        if connection.static_channels.get_by_type::<SoundChannel>().is_some() {
            match channels.sound {
                Some(_) => info!("RDP sound: the server opened the sound channel"),
                None => warn!("RDP sound: the server gave the sound channel no id"),
            }
            match channels.device {
                Some(_) => info!("RDP device channel: the server opened the device channel"),
                None => warn!("RDP device channel: the server gave the device channel no id"),
            }
        }
        let stage = ActiveStageBuilder {
            static_channels: connection.static_channels,
            user_channel_id: connection.user_channel_id,
            io_channel_id: connection.io_channel_id,
            message_channel_id: connection.message_channel_id,
            share_id: connection.share_id,
            compression_type: connection.compression_type,
            enable_server_pointer: connection.enable_server_pointer,
            pointer_software_rendering: connection.pointer_software_rendering,
        }
        .build();
        Ok(Self {
            reader,
            writer,
            stage,
            image: black(width, height)?,
            activation: connection.activation_factory,
            arrow: arrow::pixels(),
            takes_input: takes_input(connection.input_flags),
            translator: None,
            input: None,
            interval: Duration::from_secs(1) / max_fps.clamp(1, 120),
            dirty: false,
            drawn: false,
            channels,
            channel_fault: ChannelFault::default(),
        })
    }

    fn size(&self) -> (u16, u16) {
        (self.image.width(), self.image.height())
    }

    /// Show the pointer where it was last, and as an arrow until the server
    /// sends a shape.
    fn place_pointer(&mut self) -> Result<(), RdpError> {
        let (width, height) = self.size();
        let (x_position, y_position) = self
            .translator
            .as_ref()
            .map_or((width / 2, height / 2), Translator::position);
        let there = FastPathInputEvent::MouseEvent(MousePdu {
            flags: PointerFlags::MOVE,
            number_of_wheel_rotation_units: 0,
            x_position,
            y_position,
        });
        self.stage
            .process_input_pointer(&mut self.image, &[there])
            .map_err(from_session)?;
        self.show_arrow()
    }

    fn show_arrow(&mut self) -> Result<(), RdpError> {
        self.stage
            .process_pointer_update(&mut self.image, arrow::update(&self.arrow))
            .map_err(from_session)?;
        self.dirty = true;
        Ok(())
    }

    /// Run until the connection ends or the provider is dropped.
    async fn stream(
        &mut self,
        frames: &Frames,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), RdpError> {
        let _precision = remote_input::timer_precision::TimerPrecision::start();
        let mut next_frame = Instant::now();
        loop {
            let due = self.dirty && self.drawn;
            if due && Instant::now() >= next_frame {
                frames.send(self.picture());
                self.dirty = false;
                next_frame = Instant::now() + self.interval;
                continue;
            }
            let event = tokio::select! {
                biased;
                () = stopped(stop) => return Ok(()),
                input = next_input(&mut self.input) => Event::Input(input),
                () = tokio::time::sleep_until(next_frame.into()), if due => Event::FrameDue,
                pdu = self.reader.read_pdu() => {
                    Event::Server(pdu.map(|(action, pdu)| (action, pdu.to_vec())))
                }
            };
            match event {
                Event::FrameDue => {}
                Event::Input(first) => self.forward_input(first).await?,
                Event::Server(pdu) => {
                    let (action, pdu) = pdu.map_err(|e| from_io(&e))?;
                    let received_at = self.reader.last_read_at();
                    let outputs = process_server_pdu(
                        &mut self.stage,
                        &mut self.image,
                        &self.channels,
                        &mut self.channel_fault,
                        action,
                        &pdu,
                        received_at,
                    )?;
                    // The set-up of a new desktop can take seconds.
                    tokio::select! {
                        biased;
                        () = stopped(stop) => return Ok(()),
                        result = self.apply(outputs) => result?,
                    }
                }
            }
        }
    }

    /// The screen as it is now.
    fn picture(&self) -> Frame {
        let mut rgba = self.image.data().to_vec();
        // Some servers leave the unused fourth byte at zero.
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Frame {
            width: self.image.width().into(),
            height: self.image.height().into(),
            rgba,
        }
    }

    async fn apply(&mut self, outputs: Vec<ActiveStageOutput>) -> Result<(), RdpError> {
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(frame) => self.write(&frame).await?,
                ActiveStageOutput::GraphicsUpdate(_) => {
                    self.dirty = true;
                    self.drawn = true;
                }
                ActiveStageOutput::PointerDefault => self.show_arrow()?,
                ActiveStageOutput::DeactivateAll => self.reactivate().await?,
                ActiveStageOutput::Terminate(reason) => {
                    return Err(match (self.stage.take_server_error_info(), reason) {
                        (Some(info), _) => from_error_info(info),
                        // How a server says that the user signed out when it
                        // gives no reason of its own.
                        (None, GracefulDisconnectReason::UserInitiated) => {
                            RdpError::EndedByServer { reason: EndReason::SignedOut }
                        }
                        (None, reason) => RdpError::EndedByServer {
                            reason: EndReason::Other(reason.description()),
                        },
                    });
                }
                ActiveStageOutput::ServerRedirection(_) => return Err(redirected()),
                // Windows shows these on the screen as well.
                ActiveStageOutput::LogonErrors(errors) => debug!("RDP logon notice: {errors:?}"),
                _ => {}
            }
        }
        Ok(())
    }

    /// The server takes the desktop down and sets it up again, usually with
    /// another size.
    async fn reactivate(&mut self) -> Result<(), RdpError> {
        let mut activation = self.activation.create();
        let mut buffer = WriteBuf::new();
        let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
        loop {
            let step = reactivation_step_read(
                &mut self.reader,
                &mut activation,
                &mut self.stage,
                &mut self.image,
                &self.channels,
                &mut self.channel_fault,
                &mut buffer,
                deadline,
            );
            let step = tokio::time::timeout_at(deadline, step)
                .await
                .map_err(|_| no_desktop())??;
            match step {
                // The channel answered a sound or device PDU; the
                // activation state is untouched, so the loop reads on.
                ReactivateStep::Channel(outputs) => {
                    for output in outputs {
                        if let ActiveStageOutput::ResponseFrame(frame) = output {
                            self.write(&frame).await?;
                        }
                    }
                    continue;
                }
                ReactivateStep::Sequence(written) => {
                    if written.size().is_some() {
                        self.write(buffer.filled()).await?;
                    }
                }
            }
            match activation.connection_activation_state() {
                ConnectionActivationState::Redirected { .. } => return Err(redirected()),
                ConnectionActivationState::Finalized {
                    desktop_size: DesktopSize { width, height },
                    share_id,
                    input_flags,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                    ..
                } => {
                    info!("RDP desktop is now {width}x{height}");
                    self.image = black(width, height)?;
                    self.drawn = false;
                    self.takes_input = takes_input(input_flags);
                    if !self.takes_input {
                        // The window sees the closed queue and stops sending.
                        self.input = None;
                    }
                    if !self.stage.reactivate(
                        activation.io_channel_id(),
                        activation.user_channel_id(),
                        share_id,
                        enable_server_pointer,
                        pointer_software_rendering,
                        static_channel_chunk_size,
                    ) {
                        return Err(RdpError::Protocol("invalid channel chunk size".to_string()));
                    }
                    if let Some(translator) = self.translator.as_mut() {
                        translator.resize((width, height));
                    }
                    return self.place_pointer();
                }
                _ => {}
            }
        }
    }

    /// Send `first` and everything else the window has queued.
    async fn forward_input(&mut self, first: Option<RemoteInput>) -> Result<(), RdpError> {
        let (Some(first), Some(queue), Some(translator)) =
            (first, self.input.as_mut(), self.translator.as_ref())
        else {
            // A newer connection owns the slot now.
            self.input = None;
            return Ok(());
        };
        let mut messages = vec![first];
        while let Ok(message) = queue.try_recv() {
            messages.push(message);
        }
        translator.received(messages.len());
        let batch = translator.translate(messages);
        self.send(&batch).await
    }

    async fn release_all(&mut self) -> Result<(), RdpError> {
        match self.translator.as_ref().map(Translator::release_all) {
            Some(batch) => self.send(&batch).await,
            None => Ok(()),
        }
    }

    async fn send(&mut self, batch: &Batch) -> Result<(), RdpError> {
        // Also moves the pointer in our picture, without waiting for the
        // server.
        let outputs = self
            .stage
            .process_fastpath_input(&mut self.image, &batch.events)
            .map_err(from_session)?;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(frame) => self.write(&frame).await?,
                _ => self.dirty = true,
            }
        }
        if let Some(translator) = &self.translator {
            translator.sent(batch);
        }
        Ok(())
    }

    async fn write(&mut self, data: &[u8]) -> Result<(), RdpError> {
        if data.is_empty() {
            return Ok(());
        }
        let write = async {
            self.writer.write_all(data).await?;
            // TLS keeps what the socket did not take; without this a key
            // release could wait there for the next write.
            self.writer.get_inner_mut().0.flush().await
        };
        tokio::time::timeout(WRITE_TIMEOUT, write)
            .await
            .map_err(|_| RdpError::ConnectionLost("the server stopped reading".to_string()))?
            .map_err(|e| from_io(&e))
    }

    /// Release what is held and say goodbye. The session on the machine
    /// stays logged in.
    async fn close(mut self) {
        // No more presses; what is still queued is dropped with the channel.
        self.input = None;
        let goodbye = async {
            self.release_all().await?;
            let (mut writer, _) = self.writer.into_inner();
            writer.shutdown().await.map_err(|e| from_io(&e))?;
            // Closing with unread data makes the system reset the
            // connection, and the machine may then never see the releases.
            while self.reader.read_pdu().await.is_ok() {}
            Ok::<(), RdpError>(())
        };
        if let Ok(Err(e)) = tokio::time::timeout(CLOSE_TIMEOUT, goodbye).await {
            debug!("RDP goodbye failed: {e}");
        }
    }
}

/// The next message from the window; never, when there is no input.
async fn next_input(input: &mut Option<mpsc::Receiver<RemoteInput>>) -> Option<RemoteInput> {
    match input {
        Some(input) => input.recv().await,
        None => std::future::pending().await,
    }
}

fn takes_input(flags: InputFlags) -> bool {
    flags.intersects(InputFlags::FASTPATH_INPUT | InputFlags::FASTPATH_INPUT_2)
}

#[cfg(test)]
#[path = "driver_sound_tests.rs"]
mod driver_sound_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::DeviceChannel;
    use core_pipeline::SoundSink;
    use ironrdp_core::{encode_vec, impl_as_any};
    use ironrdp_pdu::gcc::ChannelName;
    use ironrdp_pdu::rdp::vc::{ChannelControlFlags, ChannelPduHeader};
    use ironrdp_pdu::x224::X224;
    use ironrdp_pdu::{Action, PduResult};
    use ironrdp_rdpsnd::pdu::{
        AudioFormat, ServerAudioFormatPdu, ServerAudioOutputPdu, Version, WaveFormat,
    };
    use ironrdp_svc::{StaticChannelSet, SvcClientProcessor, SvcMessage, SvcProcessor};
    use std::any::TypeId;
    use std::borrow::Cow;

    /// A sink that does nothing.
    pub(super) fn sink() -> SoundSink {
        Box::new(|_| {})
    }

    /// A second static channel, so that S2 can break a chunk on a channel
    /// that is not the sound one.
    #[derive(Debug)]
    struct OtherChannel;

    impl_as_any!(OtherChannel);

    impl SvcProcessor for OtherChannel {
        fn channel_name(&self) -> ChannelName {
            ChannelName::from_static(b"other\0\0\0")
        }

        fn process(&mut self, _payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
            Ok(Vec::new())
        }
    }

    impl SvcClientProcessor for OtherChannel {}

    /// One server frame: X224 carrying an MCS Send Data Indication for
    /// `channel_id`, whose user data is `chunk` — a channel PDU header
    /// and its bytes, as the library's own encoders make them. The
    /// initiator id is the user channel id, as in a real session; MCS
    /// encodes it relative to 1001, so it must not be zero.
    pub(super) fn server_frame(channel_id: u16, chunk: &[u8]) -> Vec<u8> {
        let indication = ironrdp_pdu::mcs::SendDataIndication {
            initiator_id: 1003,
            channel_id,
            user_data: Cow::Owned(chunk.to_vec()),
        };
        encode_vec(&X224(indication)).expect("the frame encodes")
    }

    /// One channel chunk as the server sends it: a channel PDU header
    /// declaring `length` bytes with `flags`, followed by `data`.
    pub(super) fn chunk(flags: ChannelControlFlags, length: u32, data: &[u8]) -> Vec<u8> {
        let mut out = encode_vec(&ChannelPduHeader { length, flags }).expect("the header encodes");
        out.extend_from_slice(data);
        out
    }

    /// A complete server format message: one RDPSND AudioFormat PDU in a
    /// single first-and-last fragment.
    pub(super) fn format_message() -> Vec<u8> {
        let format = AudioFormat {
            format: WaveFormat::PCM,
            n_channels: 2,
            n_samples_per_sec: 48_000,
            n_avg_bytes_per_sec: 48_000 * 2 * 2,
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        };
        let pdu = ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
            version: Version::V8,
            formats: vec![format],
        });
        let data = encode_vec(&pdu).expect("the format PDU encodes");
        let length = u32::try_from(data.len()).expect("the format PDU fits in a u32");
        chunk(
            ChannelControlFlags::FLAG_FIRST | ChannelControlFlags::FLAG_LAST,
            length,
            &data,
        )
    }

    /// A real stage with the sound channel at 1004, a stub channel at
    /// 1005 and the device channel at 1006, the way a connected session
    /// would have them.
    fn sound_stage() -> ActiveStage {
        let mut static_channels = StaticChannelSet::new();
        static_channels.insert(SoundChannel::new(sink()));
        // The attach returns the previous id, none on the first attach;
        // the lookup below is the one the session itself uses.
        static_channels.attach_channel_id(TypeId::of::<SoundChannel>(), 1004);
        assert_eq!(
            static_channels.get_channel_id_by_type::<SoundChannel>(),
            Some(1004)
        );
        static_channels.insert(OtherChannel);
        static_channels.attach_channel_id(TypeId::of::<OtherChannel>(), 1005);
        assert_eq!(
            static_channels.get_channel_id_by_type::<OtherChannel>(),
            Some(1005)
        );
        static_channels.insert(DeviceChannel::new("pouncelot".to_string()));
        static_channels.attach_channel_id(TypeId::of::<DeviceChannel>(), 1006);
        assert_eq!(
            static_channels.get_channel_id_by_type::<DeviceChannel>(),
            Some(1006)
        );
        ActiveStageBuilder {
            static_channels,
            user_channel_id: 1003,
            io_channel_id: 1002,
            message_channel_id: None,
            share_id: 0,
            compression_type: None,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        }
        .build()
    }

    /// A broken frame is warned about once per channel, and the line says
    /// which channel it is on.
    #[test]
    fn a_broken_frame_is_warned_once_per_channel() {
        crate::log_capture_tests::install();
        // Lines earlier tests left on this thread must not count.
        crate::log_capture_tests::take_lines();

        let mut stage = sound_stage();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
        let mut fault = ChannelFault::default();
        let channels = ChannelPair { sound: Some(1004), device: Some(1006) };
        let broken_sound =
            server_frame(1004, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));
        let broken_device =
            server_frame(1006, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));

        // Two broken frames on each channel; each gets one warning.
        for _ in 0..2 {
            for broken in [&broken_sound, &broken_device] {
                process_server_pdu(
                    &mut stage,
                    &mut image,
                    &channels,
                    &mut fault,
                    Action::X224,
                    broken,
                    None,
                )
                .expect("a broken frame never ends the session");
            }
        }

        let lines = crate::log_capture_tests::take_lines();
        let count = |needle: &str| lines.iter().filter(|line| line.contains(needle)).count();
        assert_eq!(
            count("RDP sound: ignoring"),
            1,
            "the sound warning exactly once: {lines:?}"
        );
        assert_eq!(
            count("RDP device channel: ignoring"),
            1,
            "the device channel warning exactly once: {lines:?}"
        );
    }

    /// Rows D1 and D2 of T11b: with a sink the connector plays the audio
    /// on this machine and announces the `rdpsnd` and `rdpdr` static
    /// channels; without one, nothing about the connector changes.
    #[test]
    fn add_sound_sets_up_the_sink_and_leaves_everything_else_alone() {
        let mut with = anonymous_connector(1280, 720);
        add_sound(&mut with, Some(sink()));
        assert_eq!(
            with.config.audio_playback_mode,
            Some(AudioPlaybackMode::Client)
        );
        assert_eq!(with.static_channels.len(), 2, "two static channels");
        assert!(
            with.static_channels
                .get_by_channel_name(&ChannelName::from_static(b"rdpsnd\0\0"))
                .is_some(),
            "the channel is named rdpsnd"
        );
        let (_, device) = with
            .static_channels
            .get_by_channel_name(&ChannelName::from_static(b"rdpdr\0\0\0"))
            .expect("the channel is named rdpdr");
        let device = device
            .channel_processor_downcast_ref::<DeviceChannel>()
            .expect("the rdpdr channel carries the device channel");
        assert_eq!(
            device.client_name(),
            with.config.client_name,
            "the device channel carries the connector's client name"
        );
        assert!(
            !with.config.enable_audio_capture,
            "the microphone stays off"
        );
        assert!(
            !with.config.redirect_multiple_audio_devices,
            "one device only"
        );

        let mut without = anonymous_connector(1280, 720);
        add_sound(&mut without, None);
        assert_eq!(
            without.config.audio_playback_mode,
            Some(AudioPlaybackMode::Disabled)
        );
        assert!(without.static_channels.is_empty(), "no static channel");
        assert!(!without.config.enable_audio_capture);
        assert!(!without.config.redirect_multiple_audio_devices);
    }

    /// Row S1 of T11-B3: a broken chunk on the sound channel — a last
    /// fragment with no first fragment before it — is warned about once
    /// and dropped; the session goes on, and a good message on the
    /// channel is still answered.
    #[test]
    fn s1_a_broken_chunk_on_the_sound_channel_never_ends_the_session() {
        let mut stage = sound_stage();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
        let mut fault = ChannelFault::default();
        let channels = ChannelPair { sound: Some(1004), device: Some(1006) };

        let broken = server_frame(1004, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &broken,
            None,
        )
        .expect("a sound fault never ends the session");
        assert!(outputs.is_empty(), "the broken chunk produces no outputs");
        assert!(fault.sound_warned, "the sound fault is warned about");
        assert!(!fault.device_warned, "the device channel is not warned about");

        let good = server_frame(1004, &format_message());
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &good,
            None,
        )
        .expect("the channel still works after a fault");
        assert!(
            outputs
                .iter()
                .any(|output| matches!(output, ActiveStageOutput::ResponseFrame(_))),
            "the format message is answered: {outputs:?}"
        );
    }

    /// Row M1 of T11-B3: a first fragment that declares 1 GiB is refused
    /// by the channel's own message limit and keeps nothing; the session
    /// goes on, and a good, complete format message is still answered.
    /// Without the SoundChannel's max_message_size this test fails: the
    /// declaration would open a sequence that the good message then
    /// trips over.
    #[test]
    fn m1_an_oversize_first_fragment_is_refused_and_keeps_nothing() {
        let mut stage = sound_stage();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
        let mut fault = ChannelFault::default();
        let channels = ChannelPair { sound: Some(1004), device: Some(1006) };

        let oversize = server_frame(1004, &chunk(ChannelControlFlags::FLAG_FIRST, 1 << 30, &[7; 8]));
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &oversize,
            None,
        )
        .expect("an oversize sound fragment never ends the session");
        assert!(outputs.is_empty(), "the oversize fragment produces no outputs");

        let good = server_frame(1004, &format_message());
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &good,
            None,
        )
        .expect("the channel still works after the refusal");
        assert!(
            outputs
                .iter()
                .any(|output| matches!(output, ActiveStageOutput::ResponseFrame(_))),
            "the format message is answered: {outputs:?}"
        );
    }

    /// A deadline no test reaches.
    fn far() -> tokio::time::Instant {
        tokio::time::Instant::now() + Duration::from_secs(3600)
    }

    /// Sound that keeps arriving must not hold the reactivation open: after
    /// the deadline a sound PDU ends it like any other wait.
    #[test]
    fn r2_sound_does_not_extend_the_reactivation_deadline() {
        let runtime = runtime().expect("the runtime starts");
        runtime.block_on(async {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            server
                .write_all(&server_frame(1004, &format_message()))
                .await
                .expect("the sound frame is queued");
            let connector = anonymous_connector(1280, 720);
            let factory =
                ironrdp_connector::connection_activation::ConnectionActivationFactory::new(
                    connector.config, 1002, 1003,
                );
            let mut sequence = factory.create();
            let past = tokio::time::Instant::now() - Duration::from_secs(1);
            let error = reactivation_step_read(
                &mut TokioFramed::new(client),
                &mut sequence,
                &mut sound_stage(),
                &mut DecodedImage::new(PixelFormat::RgbA32, 64, 64),
                &ChannelPair { sound: Some(1004), device: Some(1006) },
                &mut ChannelFault::default(),
                &mut WriteBuf::new(),
                past,
            )
            .await
            .expect_err("sound after the deadline ends the reactivation");
            assert!(matches!(error, RdpError::ConnectionLost(_)), "{error}");
        });
    }

    /// Row R1 of T11-B4: a sound PDU arriving while the desktop is set up
    /// again is answered by the channel and the activation sequence never
    /// sees it; the next frame, on the io channel, still goes to the
    /// sequence. No network and no timing: the framed reader sits over one
    /// end of an in-memory duplex with the bytes already written.
    #[test]
    fn r1_a_sound_pdu_during_reactivation_never_reaches_the_sequence() {
        let runtime = runtime().expect("the runtime starts");
        runtime.block_on(async {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            server
                .write_all(&server_frame(1004, &format_message()))
                .await
                .expect("the sound frame is queued");

            let connector = anonymous_connector(1280, 720);
            let factory =
                ironrdp_connector::connection_activation::ConnectionActivationFactory::new(
                    connector.config, 1002, 1003,
                );
            let mut sequence = factory.create();
            let mut stage = sound_stage();
            let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
            let mut fault = ChannelFault::default();
            let channels = ChannelPair { sound: Some(1004), device: Some(1006) };
            let mut framed = TokioFramed::new(client);
            let mut buffer = WriteBuf::new();

            // The sound format message: the channel answers it, the
            // sequence stays where it was.
            let step = reactivation_step_read(
                &mut framed,
                &mut sequence,
                &mut stage,
                &mut image,
                &channels,
                &mut fault,
                &mut buffer,
                far(),
            )
            .await
            .expect("a sound PDU never ends the reactivation");
            match step {
                ReactivateStep::Channel(outputs) => assert!(
                    outputs
                        .iter()
                        .any(|output| matches!(output, ActiveStageOutput::ResponseFrame(_))),
                    "the format message is answered: {outputs:?}"
                ),
                ReactivateStep::Sequence(written) => {
                    panic!("the sound PDU went to the activation sequence: {written:?}")
                }
            }
            assert!(
                matches!(
                    sequence.connection_activation_state(),
                    ConnectionActivationState::CapabilitiesExchange
                ),
                "the sequence is still in the state it was in"
            );

            // A frame on the io channel still goes to the sequence: the
            // server Deactivate All PDU is skipped by the sequence, which
            // stays in the same state — but the sequence took the frame.
            let deactivate_all = encode_vec(&ironrdp_pdu::rdp::headers::ShareControlHeader {
                share_control_pdu:
                    ironrdp_pdu::rdp::headers::ShareControlPdu::ServerDeactivateAll(
                        ironrdp_pdu::rdp::headers::ServerDeactivateAll,
                    ),
                pdu_source: 0,
                share_id: 0,
            })
            .expect("the PDU encodes");
            server
                .write_all(&server_frame(1002, &deactivate_all))
                .await
                .expect("the io frame is queued");
            let step = reactivation_step_read(
                &mut framed,
                &mut sequence,
                &mut stage,
                &mut image,
                &channels,
                &mut fault,
                &mut buffer,
                far(),
            )
            .await
            .expect("the io frame steps the sequence");
            assert!(
                matches!(step, ReactivateStep::Sequence(_)),
                "the io channel frame went to the sequence, not to sound"
            );
        });
    }

    /// Row R1 of T11-B4, the other half: with sound off there is no sound
    /// channel to route on, so the same frame goes to the sequence as
    /// today — the sequence decodes it as a Share Control PDU and fails,
    /// which is exactly the behaviour before the sound path existed.
    #[test]
    fn r1_with_sound_off_the_sound_frame_goes_to_the_sequence() {
        let runtime = runtime().expect("the runtime starts");
        runtime.block_on(async {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            server
                .write_all(&server_frame(1004, &format_message()))
                .await
                .expect("the sound frame is queued");

            let connector = anonymous_connector(1280, 720);
            let factory =
                ironrdp_connector::connection_activation::ConnectionActivationFactory::new(
                    connector.config, 1002, 1003,
                );
            let mut sequence = factory.create();
            let mut stage = sound_stage();
            let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
            let mut fault = ChannelFault::default();
            let mut framed = TokioFramed::new(client);
            let mut buffer = WriteBuf::new();

            let error = reactivation_step_read(
                &mut framed,
                &mut sequence,
                &mut stage,
                &mut image,
                &ChannelPair::default(),
                &mut fault,
                &mut buffer,
                far(),
            )
            .await
            .expect_err("with sound off the sequence takes the frame and fails as today");
            assert!(matches!(error, RdpError::Protocol(_)), "{error}");
            assert!(
                !fault.sound_warned && !fault.device_warned,
                "a frame that went to the sequence is not a channel fault"
            );
        });
    }

    /// Row S2 of T11-B3: the same broken chunk is still an error when it
    /// is not on the sound channel — on another channel, or when the
    /// session has no sound channel at all.
    #[test]
    fn s2_a_broken_chunk_elsewhere_is_still_an_error() {
        let mut stage = sound_stage();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
        let mut fault = ChannelFault::default();
        let channels = ChannelPair { sound: Some(1004), device: Some(1006) };

        // A broken chunk on the other channel: the session ends.
        let broken = server_frame(1005, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));
        let error = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &broken,
            None,
        )
        .expect_err("a broken chunk on another channel ends the session");
        assert!(matches!(error, RdpError::Protocol(_)), "{error}");
        assert!(
            !fault.sound_warned && !fault.device_warned,
            "a fault that is not on a channel of the session is not a channel fault"
        );

        // The same broken frame on the sound channel, but with no channels
        // in the session: the session ends as before.
        let broken = server_frame(1004, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));
        let error = process_server_pdu(
            &mut stage,
            &mut image,
            &ChannelPair::default(),
            &mut fault,
            Action::X224,
            &broken,
            None,
        )
        .expect_err("without a sound channel the session ends as before");
        assert!(matches!(error, RdpError::Protocol(_)), "{error}");
    }

    /// A server announce on the device channel: the core component, the
    /// announce packet id, version 1.13 and a client id ([MS-RDPEFS]
    /// 2.2.2.2), the bytes the channel answers with the announce reply
    /// and the client name.
    pub(super) fn device_announce() -> Vec<u8> {
        let mut payload = vec![0x72, 0x44, 0x6E, 0x49]; // core, server announce
        payload.extend_from_slice(&[0x01, 0x00, 0x0D, 0x00]); // version 1.13
        payload.extend_from_slice(&[0x78, 0x56, 0x34, 0x12]); // client id
        chunk(
            ChannelControlFlags::FLAG_FIRST | ChannelControlFlags::FLAG_LAST,
            u32::try_from(payload.len()).expect("the announce fits in a u32"),
            &payload,
        )
    }

    /// Row S1 of T11b on the device channel: a broken chunk — a last
    /// fragment with no first fragment before it — and a message over the
    /// channel's size limit are warned about once and dropped; the
    /// session goes on, and a good server announce on the channel is still
    /// answered.
    #[test]
    fn s1_a_broken_chunk_on_the_device_channel_never_ends_the_session() {
        let mut stage = sound_stage();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
        let mut fault = ChannelFault::default();
        let channels = ChannelPair { sound: Some(1004), device: Some(1006) };

        let broken = server_frame(1006, &chunk(ChannelControlFlags::FLAG_LAST, 3, &[1, 2, 3]));
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &broken,
            None,
        )
        .expect("a device fault never ends the session");
        assert!(outputs.is_empty(), "the broken chunk produces no outputs");
        assert!(fault.device_warned, "the device fault is warned about");
        assert!(!fault.sound_warned, "the sound channel is not warned about");

        let oversize = server_frame(1006, &chunk(ChannelControlFlags::FLAG_FIRST, 1 << 30, &[7; 8]));
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &oversize,
            None,
        )
        .expect("an oversize device fragment never ends the session");
        assert!(outputs.is_empty(), "the oversize fragment produces no outputs");

        let good = server_frame(1006, &device_announce());
        let outputs = process_server_pdu(
            &mut stage,
            &mut image,
            &channels,
            &mut fault,
            Action::X224,
            &good,
            None,
        )
        .expect("the channel still works after a fault");
        assert!(
            outputs
                .iter()
                .any(|output| matches!(output, ActiveStageOutput::ResponseFrame(_))),
            "the announce is answered: {outputs:?}"
        );
    }

    /// Row S2 of T11b on the device channel: a frame on the device channel
    /// arriving while the desktop is set up again is answered by the stage
    /// and the activation sequence never sees it; after the deadline it is
    /// refused like sound.
    #[test]
    fn s2_a_device_pdu_during_reactivation_never_reaches_the_sequence() {
        let runtime = runtime().expect("the runtime starts");
        runtime.block_on(async {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            server
                .write_all(&server_frame(1006, &device_announce()))
                .await
                .expect("the device frame is queued");

            let connector = anonymous_connector(1280, 720);
            let factory =
                ironrdp_connector::connection_activation::ConnectionActivationFactory::new(
                    connector.config, 1002, 1003,
                );
            let mut sequence = factory.create();
            let mut stage = sound_stage();
            let mut image = DecodedImage::new(PixelFormat::RgbA32, 64, 64);
            let mut fault = ChannelFault::default();
            let channels = ChannelPair { sound: Some(1004), device: Some(1006) };
            let mut framed = TokioFramed::new(client);
            let mut buffer = WriteBuf::new();

            // The device announce: the channel answers it, the sequence
            // stays where it was.
            let step = reactivation_step_read(
                &mut framed,
                &mut sequence,
                &mut stage,
                &mut image,
                &channels,
                &mut fault,
                &mut buffer,
                far(),
            )
            .await
            .expect("a device PDU never ends the reactivation");
            match step {
                ReactivateStep::Channel(outputs) => assert!(
                    outputs
                        .iter()
                        .any(|output| matches!(output, ActiveStageOutput::ResponseFrame(_))),
                    "the announce is answered: {outputs:?}"
                ),
                ReactivateStep::Sequence(written) => {
                    panic!("the device PDU went to the activation sequence: {written:?}")
                }
            }
            assert!(
                matches!(
                    sequence.connection_activation_state(),
                    ConnectionActivationState::CapabilitiesExchange
                ),
                "the sequence is still in the state it was in"
            );

            // After the deadline the same frame is refused, like sound:
            // the deadline is checked after the read, so a frame must be
            // there for the read to take.
            server
                .write_all(&server_frame(1006, &device_announce()))
                .await
                .expect("the second device frame is queued");
            let past = tokio::time::Instant::now() - Duration::from_secs(1);
            let error = reactivation_step_read(
                &mut framed,
                &mut sequence,
                &mut stage,
                &mut image,
                &channels,
                &mut fault,
                &mut buffer,
                past,
            )
            .await
            .expect_err("a device PDU after the deadline ends the reactivation");
            assert!(matches!(error, RdpError::ConnectionLost(_)), "{error}");
        });
    }
}
