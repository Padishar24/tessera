//! Readings for the task bar's modules: volume, network and the media
//! playing. Same API as on Windows: each reader belongs to one worker thread
//! of the task bar (`wm/modules.rs`), which polls it (volume every 400 ms,
//! network every 3 s, media every second) and sends changes to the main
//! thread; nothing here runs on the main thread, and every call is bounded
//! by a timeout.
//!
//! - **Volume**: PulseAudio's native protocol, which PipeWire speaks too
//!   (`pipewire-pulse`, standard on Ubuntu/Pop!_OS), over one Unix socket
//!   that stays open: a reading is one request of a few hundred bytes, where
//!   starting `wpctl` or `pactl` would cost about 10 ms of CPU, 2.5 times a
//!   second. Without a PulseAudio socket, `wpctl` (WirePlumber, part of every
//!   PipeWire setup) is the fallback, read at most every
//!   [`WPCTL_EVERY`].
//! - **Network**: NetworkManager over D-Bus (system bus): the type of the
//!   primary connection and NetworkManager's connectivity check. Without
//!   NetworkManager: the interfaces with a default route
//!   (`/proc/net/route`, `/proc/net/ipv6_route`) and their kind from
//!   `/sys/class/net`.
//! - **Media**: MPRIS over D-Bus (session bus), the interface every Linux
//!   media player and browser offers: title, artist, playing or paused, and
//!   play/pause, next and previous.
//!
//! The battery is read in [`crate::health`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;
use pulseaudio::protocol;
use zbus::blocking::Connection;

use crate::dbus::{self, Bus, Properties};

/// On Windows initializes COM for the thread; nothing to do here.
pub struct ComThread(());

impl ComThread {
    pub fn init() -> Self {
        Self(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    /// 0 – 100.
    pub percent: u8,
    pub muted: bool,
}

/// The sink (playback device) PulseAudio uses by default; looked up anew
/// on every request, so a change of the default device is followed.
const DEFAULT_SINK: &str = "@DEFAULT_SINK@";
/// The source (recording device, the microphone) used by default.
const DEFAULT_SOURCE: &str = "@DEFAULT_SOURCE@";
/// The same for `wpctl`.
const WPCTL_SINK: &str = "@DEFAULT_AUDIO_SINK@";
const WPCTL_SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";
/// How long a request to the sound server may take.
const AUDIO_TIMEOUT: Duration = Duration::from_secs(1);
/// `wpctl` is started at most this often for a reading (the task bar asks
/// more often); right after a change it is read at once.
const WPCTL_EVERY: Duration = Duration::from_millis(1500);
/// PulseAudio's 100 % (0 dB) of a channel's volume.
const VOLUME_NORM: u32 = 0x10000;

/// The volume of the default playback device.
pub struct Audio {
    backend: RefCell<AudioBackend>,
}

enum AudioBackend {
    /// The connection is opened again after an error (the sound server was
    /// restarted, say), at the next reading.
    Pulse(Option<Pulse>),
    Wpctl {
        /// The last reading and when it was taken.
        last: Option<(Instant, Option<Volume>)>,
    },
}

impl Audio {
    pub fn new() -> anyhow::Result<Self> {
        let backend = match Pulse::connect() {
            Ok(pulse) => AudioBackend::Pulse(Some(pulse)),
            Err(e) => {
                tracing::debug!("PulseAudio protocol not available ({e:#}), trying wpctl");
                wpctl_volume().context("neither PulseAudio nor wpctl can read the volume")?;
                AudioBackend::Wpctl { last: None }
            }
        };
        Ok(Self {
            backend: RefCell::new(backend),
        })
    }

    /// `None` if there is no playback device.
    pub fn read(&self) -> Option<Volume> {
        match &mut *self.backend.borrow_mut() {
            AudioBackend::Pulse(pulse) => with_pulse(pulse, |p| p.volume()),
            AudioBackend::Wpctl { last } => {
                if let Some((at, volume)) = last
                    && at.elapsed() < WPCTL_EVERY
                {
                    return *volume;
                }
                let volume = wpctl_volume().ok();
                *last = Some((Instant::now(), volume));
                volume
            }
        }
    }

    pub fn toggle_mute(&self) {
        match &mut *self.backend.borrow_mut() {
            AudioBackend::Pulse(pulse) => {
                with_pulse(pulse, |p| {
                    let muted = p.sink()?.muted;
                    p.set_mute(!muted)
                });
            }
            AudioBackend::Wpctl { last } => {
                run_wpctl(&["set-mute", WPCTL_SINK, "toggle"]);
                *last = None;
            }
        }
    }

    /// Mutes the microphone (the default recording device), or turns it on
    /// again.
    pub fn toggle_mic_mute(&self) {
        match &mut *self.backend.borrow_mut() {
            AudioBackend::Pulse(pulse) => {
                with_pulse(pulse, |p| {
                    let muted = p.source()?.muted;
                    p.set_source_mute(!muted)
                });
            }
            AudioBackend::Wpctl { .. } => run_wpctl(&["set-mute", WPCTL_SOURCE, "toggle"]),
        }
    }

    /// Changes the volume by `percent` points (negative: lower), up to
    /// 100 %; raising it also unmutes, as on Windows.
    pub fn change(&self, percent: i32) {
        match &mut *self.backend.borrow_mut() {
            AudioBackend::Pulse(pulse) => {
                with_pulse(pulse, |p| {
                    let sink = p.sink()?;
                    let channels: Vec<u32> =
                        sink.cvolume.channels().iter().map(|v| v.as_u32()).collect();
                    p.set_volume(&changed_channels(&channels, percent))?;
                    if percent > 0 && sink.muted {
                        p.set_mute(false)?;
                    }
                    Ok(())
                });
            }
            AudioBackend::Wpctl { last } => {
                let step = format!(
                    "{}%{}",
                    percent.unsigned_abs(),
                    if percent < 0 { '-' } else { '+' }
                );
                // `-l 1.0`: not above 100 %.
                run_wpctl(&["set-volume", "-l", "1.0", WPCTL_SINK, &step]);
                if percent > 0 {
                    run_wpctl(&["set-mute", WPCTL_SINK, "0"]);
                }
                *last = None;
            }
        }
    }
}

/// Runs `request` on the connection, opened first if it is not; an error
/// closes it (logged once at debug level), to be opened at the next call.
fn with_pulse<T>(
    pulse: &mut Option<Pulse>,
    request: impl FnOnce(&mut Pulse) -> anyhow::Result<T>,
) -> Option<T> {
    if pulse.is_none() {
        *pulse = Pulse::connect()
            .inspect_err(|e| tracing::debug!("PulseAudio not reachable: {e:#}"))
            .ok();
    }
    let result = request(pulse.as_mut()?);
    result
        .inspect_err(|e| {
            tracing::debug!("PulseAudio request failed: {e:#}");
            *pulse = None;
        })
        .ok()
}

/// One connection to the PulseAudio server (or `pipewire-pulse`), spoken to
/// with the synchronous protocol layer of the `pulseaudio` crate: a
/// request, then its reply; nothing else arrives, since no events are
/// subscribed.
struct Pulse {
    socket: BufReader<UnixStream>,
    version: u16,
    sequence: u32,
}

impl Pulse {
    fn connect() -> anyhow::Result<Self> {
        let path = pulse_socket().context("no PulseAudio socket")?;
        let stream = UnixStream::connect(&path)
            .with_context(|| format!("{} not reachable", path.display()))?;
        Self::over(stream)
    }

    /// Introduces Tessera as a client on a new connection.
    fn over(stream: UnixStream) -> anyhow::Result<Self> {
        stream.set_read_timeout(Some(AUDIO_TIMEOUT))?;
        stream.set_write_timeout(Some(AUDIO_TIMEOUT))?;
        let mut pulse = Self {
            socket: BufReader::new(stream),
            version: protocol::MAX_VERSION,
            sequence: 0,
        };
        // PipeWire ignores the cookie; PulseAudio itself wants it.
        let cookie = pulseaudio::cookie_path_from_env()
            .and_then(|path| std::fs::read(path).ok())
            .unwrap_or_default();
        let auth = protocol::Command::Auth(protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie,
        });
        let reply: protocol::AuthReply = pulse.request(&auth)?;
        pulse.version = protocol::MAX_VERSION.min(reply.version);
        let mut props = protocol::Props::new();
        props.set(protocol::Prop::ApplicationName, c"Tessera");
        let _: protocol::SetClientNameReply =
            pulse.request(&protocol::Command::SetClientName(props))?;
        Ok(pulse)
    }

    fn send(&mut self, command: &protocol::Command) -> anyhow::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        protocol::write_command_message(
            self.socket.get_mut(),
            self.sequence,
            command,
            self.version,
        )?;
        Ok(())
    }

    fn request<R: protocol::CommandReply>(
        &mut self,
        command: &protocol::Command,
    ) -> anyhow::Result<R> {
        self.send(command)?;
        let (sequence, reply) = protocol::read_reply_message(&mut self.socket, self.version)?;
        anyhow::ensure!(sequence == self.sequence, "reply out of order");
        Ok(reply)
    }

    fn command(&mut self, command: &protocol::Command) -> anyhow::Result<()> {
        self.send(command)?;
        let sequence = protocol::read_ack_message(&mut self.socket)?;
        anyhow::ensure!(sequence == self.sequence, "reply out of order");
        Ok(())
    }

    fn sink(&mut self) -> anyhow::Result<protocol::SinkInfo> {
        self.request(&protocol::Command::GetSinkInfo(protocol::GetSinkInfo {
            index: None,
            name: Some(default_sink()),
        }))
    }

    fn source(&mut self) -> anyhow::Result<protocol::SourceInfo> {
        self.request(&protocol::Command::GetSourceInfo(protocol::GetSourceInfo {
            index: None,
            name: Some(CString::new(DEFAULT_SOURCE).expect("no NUL in the name")),
        }))
    }

    fn set_source_mute(&mut self, mute: bool) -> anyhow::Result<()> {
        self.command(&protocol::Command::SetSourceMute(
            protocol::SetDeviceMuteParams {
                device_index: None,
                device_name: Some(CString::new(DEFAULT_SOURCE).expect("no NUL in the name")),
                mute,
            },
        ))
    }

    fn volume(&mut self) -> anyhow::Result<Volume> {
        let sink = self.sink()?;
        let channels: Vec<u32> = sink.cvolume.channels().iter().map(|v| v.as_u32()).collect();
        Ok(Volume {
            percent: percent_of(&channels),
            muted: sink.muted,
        })
    }

    fn set_mute(&mut self, mute: bool) -> anyhow::Result<()> {
        self.command(&protocol::Command::SetSinkMute(
            protocol::SetDeviceMuteParams {
                device_index: None,
                device_name: Some(default_sink()),
                mute,
            },
        ))
    }

    fn set_volume(&mut self, channels: &[u32]) -> anyhow::Result<()> {
        let mut volume = protocol::ChannelVolume::empty();
        for &raw in channels {
            volume.push(protocol::Volume::from_u32_clamped(raw));
        }
        self.command(&protocol::Command::SetSinkVolume(
            protocol::SetDeviceVolumeParams {
                device_index: None,
                device_name: Some(default_sink()),
                volume,
            },
        ))
    }
}

fn default_sink() -> CString {
    CString::new(DEFAULT_SINK).expect("no NUL in the name")
}

/// Where the PulseAudio server listens: `$PULSE_SERVER` if it names a
/// Unix socket, else `pulse/native` in `$PULSE_RUNTIME_PATH` or
/// `$XDG_RUNTIME_DIR`. (The crate's own lookup gives up after the first
/// candidate that does not exist.)
fn pulse_socket() -> Option<PathBuf> {
    let env = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let server =
        env("PULSE_SERVER").and_then(|s| s.to_str()?.strip_prefix("unix:").map(PathBuf::from));
    let runtime = ["PULSE_RUNTIME_PATH", "XDG_RUNTIME_DIR"]
        .into_iter()
        .filter_map(|name| env(name).map(|dir| PathBuf::from(dir).join("pulse/native")));
    server.into_iter().chain(runtime).find(|path| path.exists())
}

/// The volume shown for a sink: its loudest channel (as volume controls
/// show it), in percent of 0 dB, at most 100. PulseAudio's percentages are
/// linear in the raw value (`pactl` and `wpctl` show the same number).
fn percent_of(channels: &[u32]) -> u8 {
    let loudest = channels.iter().copied().max().unwrap_or(0);
    let percent = (u64::from(loudest) * 100 + u64::from(VOLUME_NORM) / 2) / u64::from(VOLUME_NORM);
    percent.min(100) as u8
}

/// The channels' volumes after changing the volume by `percent` points:
/// the loudest channel gets the new volume, the others keep their balance
/// to it.
fn changed_channels(channels: &[u32], percent: i32) -> Vec<u32> {
    let now = i32::from(percent_of(channels));
    let target = (now + percent).clamp(0, 100) as u64;
    let target_raw = (target * u64::from(VOLUME_NORM) / 100) as u32;
    let loudest = channels.iter().copied().max().unwrap_or(0);
    if channels.is_empty() {
        return vec![target_raw; 2];
    }
    channels
        .iter()
        .map(|&raw| {
            if loudest == 0 {
                target_raw
            } else {
                (u64::from(raw) * u64::from(target_raw) / u64::from(loudest)) as u32
            }
        })
        .collect()
}

/// Reads the volume with `wpctl get-volume`.
fn wpctl_volume() -> anyhow::Result<Volume> {
    let output = Command::new("wpctl")
        .args(["get-volume", WPCTL_SINK])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("wpctl not started")?;
    anyhow::ensure!(output.status.success(), "wpctl failed: {}", output.status);
    parse_wpctl(&String::from_utf8_lossy(&output.stdout)).context("wpctl's output not understood")
}

fn run_wpctl(args: &[&str]) {
    let status = Command::new("wpctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !status.is_ok_and(|s| s.success()) {
        tracing::debug!(?args, "wpctl failed");
    }
}

/// `Volume: 0.40` or `Volume: 0.40 [MUTED]` (the volume as a fraction of
/// 100 %).
fn parse_wpctl(output: &str) -> Option<Volume> {
    let rest = output.trim().strip_prefix("Volume:")?.trim();
    let mut words = rest.split_whitespace();
    let fraction: f64 = words.next()?.parse().ok()?;
    let muted = words.any(|w| w == "[MUTED]");
    Some(Volume {
        percent: (fraction * 100.0).round().clamp(0.0, 100.0) as u8,
        muted,
    })
}

/// How the computer is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Wired,
    Wireless,
    /// A mobile broadband connection.
    Mobile,
    /// Connected some other way.
    Other,
    /// Not connected.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    pub link: Link,
    /// The computer reaches the internet (not only the local network).
    pub internet: bool,
}

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
/// `NM_CONNECTIVITY_*`.
const NM_CONNECTIVITY_UNKNOWN: u32 = 0;
const NM_CONNECTIVITY_FULL: u32 = 4;
/// `NM_STATE_CONNECTED_GLOBAL`.
const NM_STATE_GLOBAL: u32 = 70;

pub struct NetworkReader {
    /// `None`: no NetworkManager, the kernel's tables are read.
    nm: Option<Connection>,
}

impl NetworkReader {
    pub fn new() -> anyhow::Result<Self> {
        let nm = dbus::connect(Bus::System)
            .and_then(|conn| {
                dbus::get(&conn, NM, NM_PATH, NM, "State")?;
                Ok(conn)
            })
            .inspect_err(|e| {
                tracing::info!("NetworkManager not available ({e}), reading /sys/class/net");
            })
            .ok();
        Ok(Self { nm })
    }

    pub fn read(&self) -> Option<Network> {
        match &self.nm {
            Some(conn) => match read_nm(conn) {
                Ok(network) => Some(network),
                Err(e) => {
                    tracing::debug!("NetworkManager not readable: {e}");
                    Some(read_kernel())
                }
            },
            None => Some(read_kernel()),
        }
    }
}

fn read_nm(conn: &Connection) -> zbus::Result<Network> {
    let props = dbus::get_all(conn, NM, NM_PATH, NM)?;
    let primary = props
        .get("PrimaryConnectionType")
        .and_then(|v| dbus::as_str(v))
        .unwrap_or_default();
    let mut link = nm_link(primary);
    // A VPN carries the traffic: what matters is the connection below it.
    if link.is_none() && !primary.is_empty() {
        let actives = props
            .get("ActiveConnections")
            .map(|v| dbus::as_strings(v))
            .unwrap_or_default();
        let types = actives.iter().filter_map(|path| {
            let value = dbus::get(conn, NM, path, NM_ACTIVE, "Type").ok()?;
            dbus::as_str(&value).map(str::to_owned)
        });
        link = Some(best(types.filter_map(|t| nm_link(&t))));
    }
    let link = link.unwrap_or(Link::None);
    let number = |name: &str| props.get(name).and_then(|v| dbus::as_u32(v));
    let internet = link != Link::None
        && nm_internet(
            number("Connectivity").unwrap_or(NM_CONNECTIVITY_UNKNOWN),
            number("State").unwrap_or(0),
        );
    Ok(Network { link, internet })
}

/// The kind of a NetworkManager connection type (`PrimaryConnectionType`,
/// the `type` of a connection profile); `None` for tunnels (VPNs), whose
/// traffic goes over another connection.
fn nm_link(connection_type: &str) -> Option<Link> {
    Some(match connection_type {
        "" => Link::None,
        "802-3-ethernet" | "bridge" | "bond" | "team" | "vlan" | "macvlan" | "veth" => Link::Wired,
        "802-11-wireless" | "wifi-p2p" | "802-11-olpc-mesh" | "wimax" => Link::Wireless,
        "gsm" | "cdma" => Link::Mobile,
        "vpn" | "wireguard" | "tun" | "ip-tunnel" | "loopback" => return None,
        _ => Link::Other,
    })
}

/// Whether NetworkManager sees the internet: its connectivity check says
/// so, or, when it does not check (switched off, or not done yet), it
/// considers itself globally connected.
fn nm_internet(connectivity: u32, state: u32) -> bool {
    match connectivity {
        NM_CONNECTIVITY_FULL => true,
        NM_CONNECTIVITY_UNKNOWN => state == NM_STATE_GLOBAL,
        _ => false,
    }
}

/// Without NetworkManager: the interfaces with a default route, the best
/// of their kinds. Whether the internet is reached is not checked; a
/// default route counts.
fn read_kernel() -> Network {
    let mut interfaces = Vec::new();
    if let Ok(table) = std::fs::read_to_string("/proc/net/route") {
        interfaces.extend(default_routes_v4(&table));
    }
    if let Ok(table) = std::fs::read_to_string("/proc/net/ipv6_route") {
        interfaces.extend(default_routes_v6(&table));
    }
    let link = best(interfaces.iter().filter_map(|name| {
        let dir = PathBuf::from("/sys/class/net").join(name);
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).ok();
        let operstate = read("operstate").unwrap_or_default();
        if !matches!(operstate.trim(), "up" | "unknown") {
            return None;
        }
        kernel_link(
            read("type")
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0),
            &read("uevent").unwrap_or_default(),
            dir.join("wireless").exists() || dir.join("phy80211").exists(),
        )
    }));
    Network {
        link,
        internet: link != Link::None,
    }
}

/// The interfaces of the IPv4 default routes in `/proc/net/route`
/// (destination and mask 0, flag `RTF_UP`).
fn default_routes_v4(table: &str) -> Vec<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            // Iface Destination Gateway Flags RefCnt Use Metric Mask ...
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (&name, &destination, &flags, &mask) = (
                fields.first()?,
                fields.get(1)?,
                fields.get(3)?,
                fields.get(7)?,
            );
            let flags = u32::from_str_radix(flags, 16).ok()?;
            (destination == "00000000" && mask == "00000000" && flags & 1 != 0)
                .then(|| name.to_owned())
        })
        .collect()
}

/// The interfaces of the IPv6 default routes in `/proc/net/ipv6_route`
/// (destination `::/0`, not the loopback's "unreachable" entry).
fn default_routes_v6(table: &str) -> Vec<String> {
    table
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [destination, prefix, .., flags, name] = fields[..] else {
                return None;
            };
            let flags = u32::from_str_radix(flags, 16).ok()?;
            // RTF_UP, and not RTF_REJECT (0x0200).
            let usable = flags & 1 != 0 && flags & 0x0200 == 0;
            (destination.bytes().all(|b| b == b'0') && prefix == "00" && usable && name != "lo")
                .then(|| name.to_owned())
        })
        .collect()
}

/// The kind of a network interface from its ARP hardware type
/// (`/sys/class/net/*/type`), its `uevent` (`DEVTYPE=`) and whether it is
/// a wireless device; `None` for tunnels and the loopback.
fn kernel_link(arp_type: u32, uevent: &str, wireless: bool) -> Option<Link> {
    let devtype = uevent
        .lines()
        .find_map(|l| l.strip_prefix("DEVTYPE="))
        .unwrap_or_default();
    if wireless || devtype == "wlan" {
        return Some(Link::Wireless);
    }
    if devtype == "wwan" {
        return Some(Link::Mobile);
    }
    Some(match arp_type {
        // ARPHRD_ETHER (also bridges, bonds, VLANs).
        1 => Link::Wired,
        // ARPHRD_RAWIP: mobile broadband modems (qmi_wwan).
        519 => Link::Mobile,
        // ARPHRD_LOOPBACK, ARPHRD_NONE (tun, WireGuard), ARPHRD_TUNNEL,
        // ARPHRD_TUNNEL6, ARPHRD_SIT, ARPHRD_IPGRE.
        772 | 65534 | 768 | 769 | 776 | 778 => return None,
        _ => Link::Other,
    })
}

/// The best of several links, as on Windows: wired before wireless before
/// mobile before anything else.
fn best(links: impl Iterator<Item = Link>) -> Link {
    links.min_by_key(|l| rank(*l)).unwrap_or(Link::None)
}

fn rank(link: Link) -> u8 {
    match link {
        Link::Wired => 0,
        Link::Wireless => 1,
        Link::Mobile => 2,
        Link::Other => 3,
        Link::None => 4,
    }
}

/// What a media player plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// The player's desktop entry name (MPRIS `DesktopEntry`, e.g.
    /// `firefox`), else the name it has on the bus (`spotify`).
    pub app: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    Stop,
}

const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_ROOT: &str = "org.mpris.MediaPlayer2";
const MPRIS_PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// `playerctld` mirrors whichever player was active last: it would show
/// every player twice.
const MPRIS_PROXIES: [&str; 1] = ["org.mpris.MediaPlayer2.playerctld"];

/// One player as read from the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Player {
    /// Its name on the bus.
    bus_name: String,
    status: Status,
    title: String,
    artist: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Playing,
    Paused,
    Stopped,
}

/// The media players on the session bus (MPRIS). The player shown is one
/// that plays, else one that is paused; the one shown before is kept as
/// long as it qualifies, so that two players do not take turns.
#[derive(Default)]
pub struct MediaReader {
    /// Opened at the first reading; again after an error.
    conn: Option<Connection>,
    /// Bus name of the player shown.
    current: Option<String>,
    /// [`Media::app`] by bus name (it does not change while the player
    /// runs).
    apps: HashMap<String, String>,
}

impl MediaReader {
    pub fn new() -> Self {
        Self::default()
    }

    fn conn(&mut self) -> Option<Connection> {
        if self.conn.is_none() {
            self.conn = dbus::connect(Bus::Session)
                .inspect_err(|e| tracing::debug!("Session bus not available: {e}"))
                .ok();
        }
        self.conn.clone()
    }

    /// `None` if nothing is playing or paused.
    pub fn read(&mut self) -> Option<Media> {
        let conn = self.conn()?;
        let players = match players(&conn) {
            Ok(players) => players,
            Err(e) => {
                tracing::debug!("Media players not readable: {e}");
                self.conn = None;
                return None;
            }
        };
        self.apps
            .retain(|name, _| players.iter().any(|p| p.bus_name == *name));
        let Some(index) = choose(&players, self.current.as_deref()) else {
            self.current = None;
            return None;
        };
        let player = &players[index];
        self.current = Some(player.bus_name.clone());
        let app = self
            .apps
            .entry(player.bus_name.clone())
            .or_insert_with(|| {
                let entry = dbus::get(
                    &conn,
                    &player.bus_name,
                    MPRIS_PATH,
                    MPRIS_ROOT,
                    "DesktopEntry",
                )
                .ok()
                .and_then(|v| dbus::as_str(&v).map(str::to_owned));
                app_name(&player.bus_name, entry.as_deref())
            })
            .clone();
        Some(Media {
            title: player.title.clone(),
            artist: player.artist.clone(),
            playing: player.status == Status::Playing,
            app,
        })
    }

    /// Sent to the player shown (read first if none is yet).
    pub fn command(&mut self, command: MediaCommand) {
        if self.current.is_none() {
            self.read();
        }
        let (Some(conn), Some(player)) = (self.conn(), self.current.clone()) else {
            return;
        };
        let method = match command {
            MediaCommand::PlayPause => "PlayPause",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
            MediaCommand::Stop => "Stop",
        };
        if let Err(e) = conn.call_method(
            Some(player.as_str()),
            MPRIS_PATH,
            Some(MPRIS_PLAYER),
            method,
            &(),
        ) {
            tracing::debug!("Media command {command:?} to {player} failed: {e}");
        }
    }
}

/// The MPRIS players on the bus, sorted by bus name.
fn players(conn: &Connection) -> zbus::Result<Vec<Player>> {
    let names = zbus::blocking::fdo::DBusProxy::new(conn)?.list_names()?;
    let mut names: Vec<String> = names
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with(MPRIS_PREFIX) && !MPRIS_PROXIES.contains(&n.as_str()))
        .collect();
    names.sort();
    Ok(names
        .into_iter()
        .filter_map(|bus_name| {
            // A player that does not answer is left out.
            let props = dbus::get_all(conn, &bus_name, MPRIS_PATH, MPRIS_PLAYER).ok()?;
            Some(player_of(bus_name, &props))
        })
        .collect())
}

/// A player from the properties of its `Player` interface.
fn player_of(bus_name: String, props: &Properties) -> Player {
    let status = match props.get("PlaybackStatus").and_then(|v| dbus::as_str(v)) {
        Some("Playing") => Status::Playing,
        Some("Paused") => Status::Paused,
        _ => Status::Stopped,
    };
    let metadata = props
        .get("Metadata")
        .map(|v| dbus::as_dict(v))
        .unwrap_or_default();
    let title = metadata
        .get("xesam:title")
        .and_then(|v| dbus::as_str(v))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let artist = metadata
        .get("xesam:artist")
        .map(|v| dbus::as_strings(v).join(", "))
        .unwrap_or_default();
    Player {
        bus_name,
        status,
        title,
        artist,
    }
}

/// The player to show: those with a title that play, else those that are
/// paused; among them the one shown before, else the first.
fn choose(players: &[Player], current: Option<&str>) -> Option<usize> {
    [Status::Playing, Status::Paused]
        .into_iter()
        .find_map(|status| {
            let candidates: Vec<usize> = (0..players.len())
                .filter(|&i| players[i].status == status && !players[i].title.is_empty())
                .collect();
            candidates
                .iter()
                .copied()
                .find(|&i| Some(players[i].bus_name.as_str()) == current)
                .or(candidates.first().copied())
        })
}

/// [`Media::app`]: the desktop entry name the player gives, else its bus
/// name without the MPRIS prefix and the instance suffix of browsers
/// (`org.mpris.MediaPlayer2.firefox.instance_1_42` → `firefox`).
fn app_name(bus_name: &str, desktop_entry: Option<&str>) -> String {
    if let Some(entry) = desktop_entry.map(str::trim).filter(|e| !e.is_empty()) {
        return entry.trim_end_matches(".desktop").to_owned();
    }
    let name = bus_name.strip_prefix(MPRIS_PREFIX).unwrap_or(bus_name);
    match name.find(".instance") {
        Some(at) => name[..at].to_owned(),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::Value;

    use super::*;
    use crate::dbus::tests::owned;

    #[test]
    fn wpctl_output() {
        assert_eq!(
            parse_wpctl("Volume: 0.51\n"),
            Some(Volume {
                percent: 51,
                muted: false
            })
        );
        assert_eq!(
            parse_wpctl("Volume: 0.40 [MUTED]\n"),
            Some(Volume {
                percent: 40,
                muted: true
            })
        );
        // Above 100 % is shown as 100.
        assert_eq!(
            parse_wpctl("Volume: 1.25"),
            Some(Volume {
                percent: 100,
                muted: false
            })
        );
        assert_eq!(parse_wpctl("Volume: loud"), None);
        assert_eq!(parse_wpctl("Translate ID error"), None);
    }

    #[test]
    fn pulse_percentages() {
        // `pactl` shows 33423 as 51 %.
        assert_eq!(percent_of(&[33423, 33423]), 51);
        assert_eq!(percent_of(&[VOLUME_NORM, VOLUME_NORM / 2]), 100);
        assert_eq!(percent_of(&[VOLUME_NORM * 3 / 2]), 100);
        assert_eq!(percent_of(&[0, 0]), 0);
        assert_eq!(percent_of(&[]), 0);
    }

    #[test]
    fn changes_keep_the_balance() {
        let half = VOLUME_NORM / 2;
        let louder = changed_channels(&[half, half / 2], 10);
        assert_eq!(percent_of(&louder), 60);
        assert!(louder[0].abs_diff(louder[1] * 2) <= 1);
        assert_eq!(changed_channels(&[half, half], -80), [0, 0]);
        assert_eq!(changed_channels(&[VOLUME_NORM - 100], 5), [VOLUME_NORM]);
        // From silence every channel gets the new volume.
        assert_eq!(changed_channels(&[0, 0], 5), [VOLUME_NORM / 20; 2]);
    }

    #[test]
    fn network_manager_types() {
        assert_eq!(nm_link("802-3-ethernet"), Some(Link::Wired));
        assert_eq!(nm_link("802-11-wireless"), Some(Link::Wireless));
        assert_eq!(nm_link("gsm"), Some(Link::Mobile));
        assert_eq!(nm_link("bluetooth"), Some(Link::Other));
        assert_eq!(nm_link(""), Some(Link::None));
        assert_eq!(nm_link("wireguard"), None);
        assert_eq!(nm_link("vpn"), None);
    }

    #[test]
    fn network_manager_connectivity() {
        assert!(nm_internet(NM_CONNECTIVITY_FULL, 70));
        // Portal (2) and limited (3): only the local network.
        assert!(!nm_internet(2, 70));
        assert!(!nm_internet(3, 60));
        // Not checked: NetworkManager's own state decides.
        assert!(nm_internet(NM_CONNECTIVITY_UNKNOWN, NM_STATE_GLOBAL));
        assert!(!nm_internet(NM_CONNECTIVITY_UNKNOWN, 60));
    }

    #[test]
    fn ipv4_default_routes() {
        let table = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlp2s0\t00000000\t0102A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
wlp2s0\t0002A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
enp3s0\t00000000\t0101A8C0\t0002\t0\t0\t100\t00000000\t0\t0\t0
";
        // enp3s0's default route is not up.
        assert_eq!(default_routes_v4(table), ["wlp2s0"]);
        assert!(default_routes_v4("Iface\tDestination\n").is_empty());
    }

    #[test]
    fn ipv6_default_routes() {
        let table = "\
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003   wlp2s0
fe800000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001   wlp2s0
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200       lo
";
        assert_eq!(default_routes_v6(table), ["wlp2s0"]);
    }

    #[test]
    fn kernel_interface_kinds() {
        assert_eq!(
            kernel_link(1, "INTERFACE=enp3s0\n", false),
            Some(Link::Wired)
        );
        assert_eq!(
            kernel_link(1, "DEVTYPE=wlan\nINTERFACE=wlp2s0\n", false),
            Some(Link::Wireless)
        );
        assert_eq!(kernel_link(1, "", true), Some(Link::Wireless));
        assert_eq!(
            kernel_link(519, "DEVTYPE=wwan\n", false),
            Some(Link::Mobile)
        );
        assert_eq!(kernel_link(65534, "DEVTYPE=wireguard\n", false), None);
        assert_eq!(kernel_link(772, "", false), None);
        assert_eq!(kernel_link(512, "", false), Some(Link::Other));
    }

    #[test]
    fn best_link_wins() {
        assert_eq!(
            best([Link::Wireless, Link::Wired, Link::Mobile].into_iter()),
            Link::Wired
        );
        assert_eq!(best(std::iter::empty()), Link::None);
    }

    fn properties(status: &str, title: Option<&str>, artist: Option<Value<'static>>) -> Properties {
        let mut metadata: HashMap<&str, Value<'static>> = HashMap::new();
        if let Some(title) = title {
            metadata.insert("xesam:title", Value::from(title.to_owned()));
        }
        if let Some(artist) = artist {
            metadata.insert("xesam:artist", artist);
        }
        metadata.insert("mpris:length", Value::from(180_000_000i64));
        let mut props = Properties::new();
        props.insert("PlaybackStatus".into(), owned(status.to_owned()));
        props.insert("Metadata".into(), owned(Value::from(metadata)));
        props.insert("Volume".into(), owned(1.0f64));
        props
    }

    #[test]
    fn mpris_metadata() {
        let player = player_of(
            "org.mpris.MediaPlayer2.spotify".into(),
            &properties(
                "Playing",
                Some("Song"),
                Some(Value::from(vec!["A".to_owned(), "B".to_owned()])),
            ),
        );
        assert_eq!(
            player,
            Player {
                bus_name: "org.mpris.MediaPlayer2.spotify".into(),
                status: Status::Playing,
                title: "Song".into(),
                artist: "A, B".into(),
            }
        );
        let player = player_of(
            "x".into(),
            &properties(
                "Paused",
                Some(" Talk "),
                Some(Value::from("Solo".to_owned())),
            ),
        );
        assert_eq!(
            (player.status, player.title.as_str()),
            (Status::Paused, "Talk")
        );
        assert_eq!(player.artist, "Solo");
        let player = player_of("x".into(), &Properties::new());
        assert_eq!(player.status, Status::Stopped);
        assert!(player.title.is_empty() && player.artist.is_empty());
    }

    fn player(name: &str, status: Status, title: &str) -> Player {
        Player {
            bus_name: name.into(),
            status,
            title: title.into(),
            artist: String::new(),
        }
    }

    #[test]
    fn playing_beats_paused_and_the_shown_one_stays() {
        let players = [
            player("a", Status::Paused, "A"),
            player("b", Status::Playing, "B"),
            player("c", Status::Playing, "C"),
            player("d", Status::Stopped, "D"),
            player("e", Status::Playing, ""),
        ];
        assert_eq!(choose(&players, None), Some(1));
        assert_eq!(choose(&players, Some("c")), Some(2));
        // The shown one paused, another plays: the playing one.
        assert_eq!(choose(&players, Some("a")), Some(1));
        let paused = [
            player("a", Status::Paused, "A"),
            player("b", Status::Paused, "B"),
        ];
        assert_eq!(choose(&paused, Some("b")), Some(1));
        assert_eq!(choose(&paused, None), Some(0));
        assert_eq!(choose(&[player("d", Status::Stopped, "D")], None), None);
        assert_eq!(choose(&[], None), None);
    }

    #[test]
    fn app_names() {
        assert_eq!(
            app_name("org.mpris.MediaPlayer2.firefox.instance_1_42", None),
            "firefox"
        );
        assert_eq!(
            app_name("org.mpris.MediaPlayer2.spotify", Some("")),
            "spotify"
        );
        assert_eq!(
            app_name(
                "org.mpris.MediaPlayer2.chromium.instance9",
                Some("chromium-browser")
            ),
            "chromium-browser"
        );
        assert_eq!(
            app_name("org.mpris.MediaPlayer2.vlc", Some("vlc.desktop")),
            "vlc"
        );
    }

    /// Reads the real devices of this computer, if there are any; only that
    /// the calls work, not the values (nothing is changed).
    #[test]
    fn readers_work() {
        let _com = ComThread::init();
        if let Ok(audio) = Audio::new() {
            let _ = audio.read();
        }
        let network = NetworkReader::new().expect("network reader");
        assert!(network.read().is_some());
        let _ = MediaReader::new().read();
    }

    /// Prints what this computer reads (read-only; run with `--ignored
    /// --nocapture`).
    #[test]
    #[ignore = "prints the readings of this computer"]
    fn print_live_readings() {
        let audio = Audio::new();
        let backend = audio.as_ref().map(|a| match &*a.backend.borrow() {
            AudioBackend::Pulse(_) => "PulseAudio protocol",
            AudioBackend::Wpctl { .. } => "wpctl",
        });
        println!("audio backend: {backend:?}");
        println!("volume: {:?}", audio.ok().and_then(|a| a.read()));
        println!("wpctl: {:?}", wpctl_volume().ok());
        let network = NetworkReader::new().expect("network reader");
        println!(
            "network (NetworkManager: {}): {:?}",
            network.nm.is_some(),
            network.read()
        );
        println!("network (kernel): {:?}", read_kernel());
        let mut media = MediaReader::new();
        if let Some(conn) = media.conn() {
            println!("players: {:#?}", players(&conn));
        }
        println!("media: {:?}", media.read());
    }

    /// Sends commands to the media player shown: only on a private session
    /// bus with a test player (`TESSERA_TEST_PRIVATE_BUS=1`), never to the
    /// user's players.
    #[test]
    #[ignore = "needs a private session bus with a test player"]
    fn media_commands_on_a_private_bus() {
        if std::env::var_os("TESSERA_TEST_PRIVATE_BUS").is_none() {
            return;
        }
        let mut media = MediaReader::new();
        let before = media.read().expect("the test player");
        println!("before: {before:?}");
        media.command(MediaCommand::PlayPause);
        media.command(MediaCommand::Next);
        media.command(MediaCommand::Previous);
        let after = media.read().expect("the test player");
        println!("after: {after:?}");
        assert_ne!(before.playing, after.playing);
    }

    /// A sound server in a thread that answers like PulseAudio, with one
    /// stereo sink at 50 % / 25 %: what Tessera asks and changes, without
    /// touching the real volume.
    fn fake_pulse() -> (Pulse, std::thread::JoinHandle<Vec<protocol::Command>>) {
        let (client, server) = UnixStream::pair().expect("socket pair");
        let thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().expect("clone"));
            let mut writer = server;
            let version = protocol::MAX_VERSION;
            let mut cvolume = protocol::ChannelVolume::empty();
            cvolume.push(protocol::Volume::from_u32_clamped(VOLUME_NORM / 2));
            cvolume.push(protocol::Volume::from_u32_clamped(VOLUME_NORM / 4));
            let mut muted = true;
            let mut seen = Vec::new();
            while let Ok((seq, command)) = protocol::read_command_message(&mut reader, version) {
                match &command {
                    protocol::Command::Auth(_) => {
                        let reply = protocol::AuthReply {
                            version,
                            ..Default::default()
                        };
                        protocol::write_reply_message(&mut writer, seq, &reply, version).unwrap();
                    }
                    protocol::Command::SetClientName(_) => {
                        let reply = protocol::SetClientNameReply { client_id: 1 };
                        protocol::write_reply_message(&mut writer, seq, &reply, version).unwrap();
                    }
                    protocol::Command::GetSinkInfo(query) => {
                        assert_eq!(query.name.as_deref(), Some(c"@DEFAULT_SINK@"));
                        let mut sink = protocol::SinkInfo::new_dummy(3);
                        sink.cvolume = cvolume;
                        sink.muted = muted;
                        protocol::write_reply_message(&mut writer, seq, &sink, version).unwrap();
                    }
                    protocol::Command::SetSinkMute(params) => {
                        muted = params.mute;
                        protocol::write_ack_message(&mut writer, seq).unwrap();
                    }
                    protocol::Command::SetSinkVolume(params) => {
                        cvolume = params.volume;
                        protocol::write_ack_message(&mut writer, seq).unwrap();
                    }
                    _ => protocol::write_error(&mut writer, seq, &protocol::PulseError::Command)
                        .unwrap(),
                }
                seen.push(command);
            }
            seen
        });
        (Pulse::over(client).expect("handshake"), thread)
    }

    #[test]
    fn pulse_reads_and_changes_the_default_sink() {
        let (pulse, server) = fake_pulse();
        let audio = Audio {
            backend: RefCell::new(AudioBackend::Pulse(Some(pulse))),
        };
        assert_eq!(
            audio.read(),
            Some(Volume {
                percent: 50,
                muted: true
            })
        );
        audio.toggle_mute();
        assert_eq!(
            audio.read(),
            Some(Volume {
                percent: 50,
                muted: false
            })
        );
        audio.change(-20);
        assert_eq!(
            audio.read(),
            Some(Volume {
                percent: 30,
                muted: false
            })
        );
        audio.toggle_mute();
        // Raising unmutes.
        audio.change(5);
        assert_eq!(
            audio.read(),
            Some(Volume {
                percent: 35,
                muted: false
            })
        );
        drop(audio);
        let seen = server.join().expect("server");
        let volumes: Vec<Vec<u32>> = seen
            .iter()
            .filter_map(|c| match c {
                protocol::Command::SetSinkVolume(p) => {
                    assert_eq!(p.device_name.as_deref(), Some(c"@DEFAULT_SINK@"));
                    Some(p.volume.channels().iter().map(|v| v.as_u32()).collect())
                }
                _ => None,
            })
            .collect();
        // The balance of the channels stays.
        assert_eq!(volumes.len(), 2);
        assert!(volumes.iter().all(|v| v[0].abs_diff(v[1] * 2) <= 1));
        let mutes: Vec<bool> = seen
            .iter()
            .filter_map(|c| match c {
                protocol::Command::SetSinkMute(p) => Some(p.mute),
                _ => None,
            })
            .collect();
        assert_eq!(mutes, [false, true, false]);
    }
}
