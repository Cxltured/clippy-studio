//! Sound. The game (and Discord, if asked for) is heard through Windows' per-app loopback; the mic normally.
use super::{init_thread, now};
use crate::ring::{AudioTimeline, SAMPLE_RATE, SECOND};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, HSTRING, Ref, Result, HRESULT};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, E_FAIL, HANDLE, PROPERTYKEY};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, BLOB, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Game(u32),
    /// A device id, or empty for the Windows default.
    Mic(String),
    Friends,
    /// Whatever plays on the PC's speakers or headphones.
    Speakers,
    /// Whatever plays on the device Windows uses for calls, when that's a different one. Sound software such as SteelSeries
    /// Sonar keeps Discord there. "Every program at once" isn't used: it also picks up such software's inner copies, even of a mic.
    Calls,
    /// The sound of a capture card or webcam: a device id, and the name to call it by.
    Input { id: String, name: String },
    /// One program, by its exe name, found again whenever it restarts.
    App(String),
}

/// (id, name) of every microphone that is plugged in, and the name of the Windows default.
pub fn microphones() -> (Vec<(String, String)>, Option<String>) {
    init_thread();
    let name = |d: &IMMDevice| unsafe {
        const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
        d.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(&NAME)).map(|v| v.to_string()).ok()
    };
    unsafe {
        let Ok(list) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return (vec![], None) };
        let mut out = vec![];
        if let Ok(all) = list.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) {
            for d in (0..all.GetCount().unwrap_or(0)).filter_map(|i| all.Item(i).ok()) {
                if let (Ok(id), Some(n)) = (d.GetId(), name(&d)) {
                    out.push((id.to_string().unwrap_or_default(), n));
                    CoTaskMemFree(Some(id.0 as _));
                }
            }
        }
        (out, list.GetDefaultAudioEndpoint(eCapture, eConsole).ok().and_then(|d| name(&d)))
    }
}

/// Windows' id for the default microphone.
pub fn default_microphone() -> Option<String> {
    init_thread();
    unsafe {
        let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let id = list.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?.GetId().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as _));
        text
    }
}

type Warn = Arc<dyn Fn(Source, Option<String>) + Send + Sync>;

/// Starts listening. Trouble is reported through `warn` (`None` once it works) and retried; video never stops for it.
/// `volume` is in percent and `hold` in ms. Both can change at any time.
pub fn listen(src: Source, line: Arc<Mutex<AudioTimeline>>, epoch: i64, stop: Arc<AtomicBool>, volume: Arc<AtomicU32>, hold: Arc<AtomicU32>, warn: Warn) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("clippy-audio".into())
        .spawn(move || {
            init_thread();
            while !stop.load(Ordering::Relaxed) {
                match capture(&src, &line, epoch, &stop, &volume, &hold, &warn) {
                    Ok(()) => continue,
                    Err(e) => warn(src.clone(), Some(explain(&src, &e))),
                }
                for _ in 0..20 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .ok()
}

fn explain(src: &Source, e: &windows::core::Error) -> String {
    match src {
        Source::Mic(_) if e.code() == E_ACCESSDENIED => {
            "Windows is blocking the microphone. Turn on Settings > Privacy & security > Microphone > Let desktop apps access your microphone.".into()
        }
        Source::Mic(_) => "No working microphone found, so clips have no mic sound.".into(),
        Source::Game(_) => "Couldn't hear the game, so clips have no game sound.".into(),
        Source::Speakers | Source::Calls => "Couldn't hear the PC, so this recording has no PC sound.".into(),
        Source::Friends => "Discord isn't open, so clips won't include friends' voices.".into(),
        Source::Input { name, .. } => format!("Couldn't hear {name}, so clips have no sound from it."),
        Source::App(exe) => format!("{} isn't open, so clips have no sound from it.", exe.trim_end_matches(".exe")),
    }
}

fn capture(src: &Source, line: &Mutex<AudioTimeline>, epoch: i64, stop: &AtomicBool, volume: &AtomicU32, hold: &AtomicU32, warn: &Warn) -> Result<()> {
    unsafe {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE as u32,
            nAvgBytesPerSec: SAMPLE_RATE as u32 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let convert = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let (mut playing_on, mut app) = (None, None);
        let (client, flags) = match src {
            Source::Mic(id) => {
                let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                // A chosen mic that is unplugged falls back to the default.
                let chosen = if id.is_empty() { None } else { list.GetDevice(&HSTRING::from(id)).ok().and_then(|d| d.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()) };
                let client = match chosen {
                    Some(c) => c,
                    None => list.GetDefaultAudioEndpoint(eCapture, eConsole)?.Activate::<IAudioClient>(CLSCTX_ALL, None)?,
                };
                (client, convert)
            }
            Source::Game(pid) => (process_client(*pid)?, convert | AUDCLNT_STREAMFLAGS_LOOPBACK),
            Source::Friends => {
                let pid = crate::detect::watch::discord_pid().ok_or(windows::core::Error::from(E_FAIL))?;
                (process_client(pid)?, convert | AUDCLNT_STREAMFLAGS_LOOPBACK)
            }
            Source::Input { id, .. } => {
                let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                (list.GetDevice(&HSTRING::from(id))?.Activate::<IAudioClient>(CLSCTX_ALL, None)?, convert)
            }
            Source::App(exe) => {
                let pid = crate::detect::watch::app_pid(exe).ok_or(windows::core::Error::from(E_FAIL))?;
                app = Some((exe, pid));
                (process_client(pid)?, convert | AUDCLNT_STREAMFLAGS_LOOPBACK)
            }
            Source::Speakers | Source::Calls => {
                let (d, id) = loop {
                    if let Some(found) = output(src)? {
                        break found;
                    }
                    for _ in 0..20 {
                        if stop.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                };
                playing_on = Some(id);
                (d.Activate::<IAudioClient>(CLSCTX_ALL, None)?, convert | AUDCLNT_STREAMFLAGS_LOOPBACK)
            }
        };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let event = Event(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(event.0)?;
        let reader: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        warn(src.clone(), None);

        let mut cursor: Option<i64> = None;
        let mut hush = matches!(src, Source::Mic(_)).then(Hush::new);
        let mut checked = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            WaitForSingleObject(event.0, 200);
            if playing_on.is_some() && checked.elapsed().as_secs() >= 1 {
                checked = Instant::now();
                // Someone switched from speakers to headphones. Start again with the new one.
                if output(src)?.map(|(_, id)| id) != playing_on {
                    break;
                }
            }
            if let Some((exe, pid)) = app.filter(|_| checked.elapsed().as_secs() >= 3) {
                checked = Instant::now();
                if crate::detect::watch::app_pid(exe) != Some(pid) {
                    break;
                }
            }
            while reader.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                reader.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let heard = if qpc != 0 && flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 {
                    qpc as i64
                } else {
                    now() - frames as i64 * SECOND / SAMPLE_RATE
                };
                let measured = (heard - epoch) * SAMPLE_RATE / SECOND;
                // Follow on exactly from the last block unless the clocks have drifted 20 ms apart.
                let pos = match cursor {
                    Some(c) if (measured - c).abs() < SAMPLE_RATE / 50 => c,
                    _ => measured,
                };
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                    let s = std::slice::from_raw_parts(data.cast::<i16>(), frames as usize * 2);
                    let pos = pos + hold.load(Ordering::Relaxed) as i64 * SAMPLE_RATE / 1000;
                    match volume.load(Ordering::Relaxed) as i32 {
                        100 => line.lock().unwrap().add(pos, s),
                        v => line.lock().unwrap().add(pos, &s.iter().map(|x| (*x as i32 * v / 100).clamp(-32768, 32767) as i16).collect::<Vec<_>>()),
                    }
                    if let Some(change) = hush.as_mut().and_then(|h| h.hear(s, Instant::now())) {
                        warn(src.clone(), change.then(|| "Your microphone is silent. Check its mute button, or pick another one in settings.".into()));
                    }
                }
                cursor = Some(pos + frames as i64);
                reader.ReleaseBuffer(frames)?;
            }
        }
        client.Stop()
    }
}

/// Notices a microphone that is on but sends nothing. Even a quiet room is louder than this.
struct Hush {
    since: Instant,
    warned: bool,
}

impl Hush {
    fn new() -> Self {
        Self { since: Instant::now(), warned: false }
    }

    /// `Some(true)` when it has just gone dead, `Some(false)` when it has just come back.
    fn hear(&mut self, s: &[i16], now: Instant) -> Option<bool> {
        if s.iter().any(|x| x.unsigned_abs() > 2) {
            self.since = now;
            return std::mem::take(&mut self.warned).then_some(false);
        }
        let dead = !self.warned && now.duration_since(self.since) > Duration::from_secs(10);
        self.warned |= dead;
        dead.then_some(true)
    }
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// The device `src` plays on now and its id. `None` if calls use the same one as everything else.
unsafe fn output(src: &Source) -> Result<Option<(IMMDevice, String)>> {
    let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let get = |role| -> Result<(IMMDevice, String)> {
        let d = list.GetDefaultAudioEndpoint(eRender, role)?;
        let id = d.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as _));
        Ok((d, text))
    };
    let main = get(eConsole)?;
    if *src == Source::Speakers {
        return Ok(Some(main));
    }
    Ok(Some(get(eCommunications)?).filter(|c| c.1 != main.1))
}

/// Listens to one app and its child processes. This asks Windows' audio service, not the app.
unsafe fn process_client(pid: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Points at `params` above, so it must not be freed as if Windows had allocated it.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB { cbSize: size_of_val(&params) as u32, pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast() },
                },
            }),
        },
    });
    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
    let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*prop), &handler)?;
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| windows::core::Error::from(E_FAIL))?;
    let (mut hr, mut unk) = (HRESULT(0), None);
    op.GetActivateResult(&mut hr, &mut unk)?;
    hr.ok()?;
    unk.ok_or(windows::core::Error::from(E_FAIL))?.cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_microphone_is_noticed_once_and_cleared_when_it_speaks() {
        let mut h = Hush::new();
        let at = |s| h_start() + Duration::from_secs(s);
        fn h_start() -> Instant {
            static T: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            *T.get_or_init(Instant::now)
        }
        h.since = at(0);
        assert_eq!(h.hear(&[0, 1, -1], at(5)), None);
        assert_eq!(h.hear(&[0, 1, -1], at(11)), Some(true));
        assert_eq!(h.hear(&[0, 0], at(20)), None, "only says it once");
        assert_eq!(h.hear(&[0, 300], at(21)), Some(false));
        assert_eq!(h.hear(&[0, 0], at(30)), None);
    }
}
