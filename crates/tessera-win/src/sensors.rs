//! Readings for the task bar's modules that need COM or WinRT: volume,
//! network and the media playing. Each reader belongs to one worker thread,
//! which initializes COM (multithreaded) with [`ComThread`] first; none of
//! this runs on the main thread.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as MediaSession,
    GlobalSystemMediaTransportControlsSessionManager as MediaManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::NetworkListManager::{
    INetworkListManager, NLM_CONNECTIVITY_IPV4_INTERNET, NLM_CONNECTIVITY_IPV6_INTERNET,
    NetworkListManager,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};

/// COM for the current thread, as long as the value lives.
pub struct ComThread(bool);

impl ComThread {
    pub fn init() -> Self {
        // SAFETY: paired with CoUninitialize in Drop on the same thread.
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}

impl Drop for ComThread {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: COM was initialized on this thread by `init`.
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    /// 0 – 100.
    pub percent: u8,
    pub muted: bool,
}

/// The volume of the default playback device. The device is looked up on
/// every call, so a change of the default device is followed.
pub struct Audio {
    devices: IMMDeviceEnumerator,
}

impl Audio {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: plain COM object creation on a COM thread.
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        Ok(Self { devices })
    }

    fn endpoint(&self) -> windows::core::Result<IAudioEndpointVolume> {
        self.endpoint_of(eRender)
    }

    /// The default device of `flow`: playback or recording.
    fn endpoint_of(&self, flow: EDataFlow) -> windows::core::Result<IAudioEndpointVolume> {
        // SAFETY: valid COM objects; no activation parameters.
        unsafe {
            let device = self.devices.GetDefaultAudioEndpoint(flow, eConsole)?;
            device.Activate(CLSCTX_ALL, None)
        }
    }

    /// Mutes the microphone (the default recording device), or turns it on
    /// again.
    pub fn toggle_mic_mute(&self) {
        let Ok(endpoint) = self.endpoint_of(eCapture) else {
            return;
        };
        // SAFETY: valid COM object; no event context.
        unsafe {
            if let Ok(muted) = endpoint.GetMute() {
                let _ = endpoint.SetMute(!muted.as_bool(), std::ptr::null());
            }
        }
    }

    /// `None` if there is no playback device.
    pub fn read(&self) -> Option<Volume> {
        let endpoint = self.endpoint().ok()?;
        // SAFETY: valid COM object.
        let (level, muted) = unsafe {
            (
                endpoint.GetMasterVolumeLevelScalar().ok()?,
                endpoint.GetMute().ok()?.as_bool(),
            )
        };
        Some(Volume {
            percent: (level.clamp(0.0, 1.0) * 100.0).round() as u8,
            muted,
        })
    }

    pub fn toggle_mute(&self) {
        let Ok(endpoint) = self.endpoint() else {
            return;
        };
        // SAFETY: valid COM object; no event context.
        unsafe {
            if let Ok(muted) = endpoint.GetMute() {
                let _ = endpoint.SetMute(!muted.as_bool(), std::ptr::null());
            }
        }
    }

    /// Changes the volume by `percent` points (negative: lower).
    pub fn change(&self, percent: i32) {
        let Ok(endpoint) = self.endpoint() else {
            return;
        };
        // SAFETY: valid COM object; no event context.
        unsafe {
            if let Ok(level) = endpoint.GetMasterVolumeLevelScalar() {
                let now = (level * 100.0).round() as i32;
                let new = (now + percent).clamp(0, 100) as f32 / 100.0;
                let _ = endpoint.SetMasterVolumeLevelScalar(new, std::ptr::null());
                if percent > 0 {
                    let _ = endpoint.SetMute(false, std::ptr::null());
                }
            }
        }
    }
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
    /// Windows sees the internet (not only the local network).
    pub internet: bool,
}

/// `IfType` of the adapters (see `ipifcons.h`).
const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_WIRELESS: u32 = 71;
const IF_TYPE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_TYPE_MOBILE: [u32; 2] = [243, 244];

pub struct NetworkReader {
    list: INetworkListManager,
}

impl NetworkReader {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: plain COM object creation on a COM thread.
        let list = unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };
        Ok(Self { list })
    }

    /// Without the name of the network: reading it needs the location
    /// permission.
    pub fn read(&self) -> Option<Network> {
        // SAFETY: valid COM object.
        let connectivity = unsafe { self.list.GetConnectivity() }.ok()?;
        let internet = connectivity.0
            & (NLM_CONNECTIVITY_IPV4_INTERNET.0 | NLM_CONNECTIVITY_IPV6_INTERNET.0)
            != 0;
        Some(Network {
            link: link(),
            internet,
        })
    }
}

/// The kind of the adapters that are up and have a gateway, the best one.
fn link() -> Link {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..3 {
        // u64 elements: the list is 8-byte aligned.
        buffer.resize((size as usize).div_ceil(8), 0);
        let list = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer holds `size` bytes and stays alive while the
        // list is read below.
        let result = unsafe { GetAdaptersAddresses(0, flags, None, Some(list), &mut size) };
        match result {
            0 => {
                let mut best = Link::None;
                let mut next = list.cast_const();
                while !next.is_null() {
                    // SAFETY: a node of the list in `buffer`.
                    let adapter = unsafe { &*next };
                    next = adapter.Next;
                    if adapter.OperStatus != IfOperStatusUp || adapter.FirstGatewayAddress.is_null()
                    {
                        continue;
                    }
                    let kind = match adapter.IfType {
                        IF_TYPE_ETHERNET => Link::Wired,
                        IF_TYPE_WIRELESS => Link::Wireless,
                        t if IF_TYPE_MOBILE.contains(&t) => Link::Mobile,
                        IF_TYPE_LOOPBACK | IF_TYPE_TUNNEL => continue,
                        _ => Link::Other,
                    };
                    if rank(kind) < rank(best) {
                        best = kind;
                    }
                }
                return best;
            }
            // ERROR_BUFFER_OVERFLOW: `size` says how much is needed.
            111 => {}
            _ => return Link::None,
        }
    }
    Link::None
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

/// What a media player plays (the one Windows shows in its media controls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// AppUserModelID of the player.
    pub app: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    Stop,
}

pub struct MediaReader {
    manager: Option<MediaManager>,
}

impl Default for MediaReader {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaReader {
    pub fn new() -> Self {
        Self { manager: None }
    }

    fn session(&mut self) -> Option<MediaSession> {
        if self.manager.is_none() {
            self.manager = MediaManager::RequestAsync()
                .and_then(|request| request.join())
                .inspect_err(|e| tracing::debug!("Media controls not available: {e}"))
                .ok();
        }
        self.manager.as_ref()?.GetCurrentSession().ok()
    }

    /// `None` if nothing is playing or paused.
    pub fn read(&mut self) -> Option<Media> {
        let session = self.session()?;
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let status = session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?;
        let title = properties.Title().ok()?.to_string_lossy();
        if title.is_empty() {
            return None;
        }
        Some(Media {
            title,
            artist: properties
                .Artist()
                .map(|a| a.to_string_lossy())
                .unwrap_or_default(),
            playing: status == PlaybackStatus::Playing,
            app: session
                .SourceAppUserModelId()
                .map(|a| a.to_string_lossy())
                .unwrap_or_default(),
        })
    }

    pub fn command(&mut self, command: MediaCommand) {
        let Some(session) = self.session() else {
            return;
        };
        let sent = match command {
            MediaCommand::PlayPause => session.TryTogglePlayPauseAsync(),
            MediaCommand::Next => session.TrySkipNextAsync(),
            MediaCommand::Previous => session.TrySkipPreviousAsync(),
            MediaCommand::Stop => session.TryStopAsync(),
        };
        if let Err(e) = sent.and_then(|operation| operation.join()) {
            tracing::debug!("Media command {command:?} failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wired_beats_wireless_beats_none() {
        assert!(rank(Link::Wired) < rank(Link::Wireless));
        assert!(rank(Link::Wireless) < rank(Link::Mobile));
        assert!(rank(Link::Other) < rank(Link::None));
    }

    /// Reads the real devices; only that the calls work, not the values.
    #[test]
    fn readers_work_on_a_com_thread() {
        let _com = ComThread::init();
        if let Ok(audio) = Audio::new() {
            let _ = audio.read();
        }
        let network = NetworkReader::new().expect("network list");
        assert!(network.read().is_some());
        let _ = MediaReader::new().read();
    }
}
