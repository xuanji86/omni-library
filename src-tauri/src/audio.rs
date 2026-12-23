//! Decode on a worker. The realtime device callback only consumes bounded PCM,
//! so a slow network read never stalls CoreAudio, WASAPI or ALSA.
use crate::remote::Remote;
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SampleFormat, SizedSample,
};
use omni_core::{media, Result, Runtime};
use rodio::{source::UniformSourceIterator, Decoder, Source};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

#[derive(Default)]
struct Signal {
    stopped: AtomicBool,
    failed: AtomicBool,
    paused: AtomicBool,
    volume: AtomicU32,
    played: AtomicU64,
    drained: AtomicBool,
    finished: AtomicBool,
}
struct Session {
    #[cfg(target_os = "macos")]
    private: bool,
    key: String,
    signal: Arc<Signal>,
    timing: Arc<Mutex<Option<Timing>>>,
}
struct Timing {
    start: f64,
    duration: f64,
    samples_per_second: f64,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.signal.stopped.store(true, Relaxed);
    }
}
#[derive(Default)]
pub struct Engine(Mutex<Option<Session>>);
impl Engine {
    #[cfg(target_os = "macos")]
    pub fn has_session(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
    #[cfg(target_os = "macos")]
    pub fn playing(&self) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|s| {
            !s.signal.paused.load(Relaxed)
                && !s.signal.finished.load(Relaxed)
                && !s.signal.failed.load(Relaxed)
        })
    }
    #[cfg(target_os = "macos")]
    pub fn private_playing(&self) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|s| {
            s.private
                && !s.signal.paused.load(Relaxed)
                && !s.signal.finished.load(Relaxed)
                && !s.signal.failed.load(Relaxed)
                && s.signal.played.load(Relaxed) > 0
        })
    }

    pub fn stop(&self) {
        self.0.lock().unwrap().take();
    }
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Action {
    Start {
        #[cfg(target_os = "macos")]
        #[serde(default)]
        private: bool,
        id: String,
        bytes: u64,
        origin: Option<String>,
        offset: f64,
        paused: bool,
        volume: f32,
    },
    Pause {
        paused: bool,
    },
    Volume {
        volume: f32,
    },
    Poll,
    Stop,
}

#[tauri::command]
pub fn audio(
    engine: tauri::State<Engine>,
    app: tauri::AppHandle,
    all: tauri::State<omni_core::locations::Locations>,
    location: String,
    remote: tauri::State<Remote>,
    session: String,
    req: Action,
) -> std::result::Result<Value, String> {
    #[cfg(target_os = "macos")]
    use tauri::Manager;

    let state = if location == "remote" {
        if let Action::Start { origin: None, .. } = req {
            return Err("请选择服务端音频".into());
        }
        all.primary.clone()
    } else {
        all.playback(&location).map_err(|e| e.to_string())?
    };
    #[cfg(target_os = "macos")]
    if matches!(req, Action::Start { private: true, .. })
        && (location == "remote" || state.home != all.primary.home)
    {
        return Err("请返回原媒体库打开加密文件".into());
    }
    let events = app.clone();
    control(
        &engine,
        #[cfg(target_os = "macos")]
        &app.state::<crate::vault::Vault>(),
        &state,
        &remote,
        session,
        req,
        move |key| {
            use tauri::Emitter;
            let _ = events.emit("audio-state", key);
        },
    )
}

pub(super) fn control(
    engine: &Engine,
    #[cfg(target_os = "macos")] vault: &crate::vault::Vault,
    state: &Runtime,
    remote: &Remote,
    session: String,
    req: Action,
    wake: impl Fn(&str) + Send + 'static,
) -> std::result::Result<Value, String> {
    let mut slot = engine.0.lock().unwrap();
    if let Action::Start {
        #[cfg(target_os = "macos")]
        private,
        id,
        bytes,
        origin,
        offset,
        paused,
        volume,
    } = req
    {
        if !media::valid_id(&id)
            || !(1..=16_u64 << 30).contains(&bytes)
            || !(0.0..=1e9).contains(&offset)
        {
            return Err("音频参数无效".into());
        }
        let connection = origin.map(|o| remote.snapshot(&o)).transpose()?;
        #[cfg(target_os = "macos")]
        let home = state.home.clone();
        #[cfg(target_os = "macos")]
        let protected: Option<Box<dyn Input>> = if private {
            let stream = vault
                .reader(&crate::vault::root(&home), &id, "audio")
                .map_err(|e| e.to_string())?;
            if stream.len != bytes {
                return Err("文件长度不符".into());
            }
            Some(Box::new(stream))
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let protected: Option<Box<dyn Input>> = None;
        let local = if connection.is_none() && protected.is_none() {
            Some(media::local_asset(state, &id).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let signal = Arc::new(Signal::default());
        signal.paused.store(paused, Relaxed);
        signal.volume.store(volume.clamp(0., 1.).to_bits(), Relaxed);
        let timing = Arc::new(Mutex::new(None));
        *slot = Some(Session {
            #[cfg(target_os = "macos")]
            private: private || local.as_ref().is_some_and(|(_, hidden)| *hidden),
            key: session.clone(),
            signal: signal.clone(),
            timing: timing.clone(),
        });
        thread::Builder::new()
            .name("omni-audio".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let input = match protected {
                        Some(stream) => stream,
                        None => source(local.map(|v| v.0), id, bytes, connection, signal.clone())?,
                    };
                    play(input, bytes, offset, signal.clone(), timing, || {
                        wake(&session)
                    })
                }));
                if !matches!(result, Ok(Ok(()))) {
                    signal.failed.store(true, Relaxed);
                }
                // Hidden WebKit windows can suspend the JS poll timer. Notify from
                // the worker after output drains, never from the realtime callback.
                if !signal.stopped.load(Relaxed) {
                    wake(&session);
                }
            })
            .map_err(|_| "无法启动音频线程")?;
        return Ok(Value::Null);
    }
    let Some(current) = slot.as_ref().filter(|s| s.key == session) else {
        return Ok(Value::Null);
    };
    let signal = &current.signal;
    match req {
        Action::Pause { paused } => signal.paused.store(paused, Relaxed),
        Action::Volume { volume } => signal.volume.store(volume.clamp(0., 1.).to_bits(), Relaxed),
        Action::Stop => {
            slot.take();
        }
        Action::Poll => {
            if signal.failed.load(Relaxed) {
                return Err("无法播放，请检查音频文件、网络或输出设备。".into());
            }
            #[cfg(target_os = "macos")]
            if current.private
                && !signal.paused.load(Relaxed)
                && !signal.finished.load(Relaxed)
                && signal.played.load(Relaxed) > 0
            {
                vault.touch();
            }
            let info = current.timing.lock().unwrap();
            return Ok(match info.as_ref() {
                None => json!({"loading":true}),
                Some(t) => {
                    json!({"position":t.start+signal.played.load(Relaxed) as f64/t.samples_per_second,
                    "duration":t.duration, "ended":signal.finished.load(Relaxed)})
                }
            });
        }
        Action::Start { .. } => unreachable!(),
    }
    Ok(Value::Null)
}

trait Input: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> Input for T {}
fn source(
    path: Option<PathBuf>,
    id: String,
    bytes: u64,
    connection: Option<Remote>,
    signal: Arc<Signal>,
) -> Result<Box<dyn Input>> {
    if let Some(remote) = connection {
        return Ok(Box::new(Ranges {
            remote,
            id,
            bytes,
            pos: 0,
            base: 0,
            data: vec![],
            signal,
        }));
    }
    let path = path.ok_or("无法访问音频")?;
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let file = File::open(&path)?;
    if !media::supported("music", &ext) || file.metadata()?.len() != bytes {
        return Err("音频已改变".into());
    }
    Ok(Box::new(file))
}
struct Ranges {
    remote: Remote,
    id: String,
    bytes: u64,
    pos: u64,
    base: u64,
    data: Vec<u8>,
    signal: Arc<Signal>,
}
impl Seek for Ranges {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.bytes.checked_add_signed(n),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}
impl Read for Ranges {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.bytes || buf.is_empty() || self.signal.stopped.load(Relaxed) {
            return Ok(0);
        }
        if self.pos < self.base || self.pos - self.base >= self.data.len() as u64 {
            let end = (self.pos + 512 * 1024 - 1).min(self.bytes - 1);
            let req = tauri::http::Request::builder()
                .uri(format!("/remote-{}-{}", self.id, self.bytes))
                .header("Range", format!("bytes={}-{end}", self.pos))
                .body(vec![])
                .map_err(io::Error::other)?;
            self.data = self
                .remote
                .audio(req)
                .map_err(|_| {
                    // A failed fetch must not look like the end of a chapter.
                    self.signal.failed.store(true, Relaxed);
                    io::Error::other("音频数据请求失败")
                })?
                .into_body();
            self.base = self.pos;
        }
        let n = (&self.data[(self.pos - self.base) as usize..]).read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

type AudioDecoder = Decoder<Box<dyn Input>>;
fn decode(input: Box<dyn Input>, bytes: u64, offset: f64) -> Result<(AudioDecoder, f64, f64)> {
    let mut decoder = Decoder::builder()
        .with_data(input)
        .with_byte_len(bytes)
        .with_seekable(true)
        .with_gapless(true)
        .build()?;
    let duration = decoder
        .total_duration()
        .map(|d| d.as_secs_f64())
        .unwrap_or_default();
    let start = if offset > 0. && (duration == 0. || offset < duration) {
        decoder.try_seek(Duration::from_secs_f64(offset))?;
        offset
    } else {
        0.
    };
    Ok((decoder, start, duration))
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut rx: rtrb::Consumer<f32>,
    signal: Arc<Signal>,
) -> Result<cpal::Stream> {
    let error = signal.clone();
    Ok(device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            out.fill(T::EQUILIBRIUM);
            if signal.stopped.load(Relaxed)
                || signal.paused.load(Relaxed)
                || signal.failed.load(Relaxed)
            {
                return;
            }
            let gain = f32::from_bits(signal.volume.load(Relaxed));
            let count = rx.slots().min(out.len());
            if count == 0 && signal.drained.load(Relaxed) && rx.is_empty() {
                signal.finished.store(true, Relaxed);
            }
            if let Ok(chunk) = rx.read_chunk(count) {
                for (dest, sample) in out.iter_mut().zip(chunk) {
                    *dest = T::from_sample(gain * sample);
                }
                signal.played.fetch_add(count as u64, Relaxed);
            }
        },
        move |_| error.failed.store(true, Relaxed),
        None,
    )?)
}

fn play(
    input: Box<dyn Input>,
    bytes: u64,
    offset: f64,
    signal: Arc<Signal>,
    timing: Arc<Mutex<Option<Timing>>>,
    ready: impl Fn(),
) -> Result<()> {
    let (decoder, start, duration) = decode(input, bytes, offset)?;
    if signal.stopped.load(Relaxed) {
        return Ok(());
    }
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("没有音频输出")?;
    let supported = device.default_output_config()?;
    let config = supported.config();
    let channels = config.channels as usize;
    let rate = config.sample_rate as usize * channels;
    let mut samples = UniformSourceIterator::new(
        decoder,
        config.channels.try_into()?,
        config.sample_rate.try_into()?,
    );
    let (mut tx, rx) = rtrb::RingBuffer::new(rate / 2);
    macro_rules! open {
        ($t:ty) => {
            output::<$t>(&device, config, rx, signal.clone())?
        };
    }
    let stream = match supported.sample_format() {
        SampleFormat::F32 => open!(f32),
        SampleFormat::F64 => open!(f64),
        SampleFormat::I16 => open!(i16),
        SampleFormat::I24 => open!(cpal::I24),
        SampleFormat::I32 => open!(i32),
        SampleFormat::U16 => open!(u16),
        _ => return Err("输出设备格式不支持".into()),
    };
    let mut started = false;
    let mut suspended = false;
    while !signal.stopped.load(Relaxed)
        && !signal.failed.load(Relaxed)
        && !signal.finished.load(Relaxed)
    {
        if started && signal.paused.load(Relaxed) {
            if !suspended {
                // Some ALSA devices cannot pause. The callback emits silence
                // on those devices and does not advance the playhead.
                suspended = stream.pause().is_ok();
            }
            thread::sleep(Duration::from_millis(40));
            continue;
        }
        if suspended {
            stream.play()?;
            suspended = false;
        }
        let frames = (tx.slots() / channels).min(4096);
        if signal.drained.load(Relaxed) || frames < 256 {
            thread::sleep(Duration::from_millis(8));
            continue;
        }
        let n = frames * channels;
        let written = tx.write_chunk_uninit(n)?.fill_from_iter(&mut samples);
        if !started {
            if written == 0 {
                return Err("无音频数据".into());
            }
            if signal.stopped.load(Relaxed) {
                break;
            }
            stream.play()?;
            *timing.lock().unwrap() = Some(Timing {
                start,
                duration,
                samples_per_second: rate as f64,
            });
            started = true;
            ready();
        }
        if written < n {
            signal.drained.store(true, Relaxed);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wav_seek_and_decode() -> Result<()> {
        let mut data=b"RIFF\x24\x7d\x00\x00WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\0\x7d\0\0".to_vec();
        data.resize(32044, 0);
        let (decoder, start, duration) = decode(Box::new(io::Cursor::new(data)), 32044, 1.)?;
        assert_eq!(start, 1.);
        assert_eq!(duration, 2.);
        assert_eq!(decoder.count(), 8000);
        Ok(())
    }
    #[test]
    fn range_overflow_and_disconnect() {
        let signal = Arc::new(Signal::default());
        let mut file = Ranges {
            remote: Remote::default(),
            id: "a".repeat(32),
            bytes: 6,
            pos: 0,
            base: 0,
            data: vec![1, 2, 3],
            signal: signal.clone(),
        };
        let mut buf = [0; 4];
        assert!(file.seek(SeekFrom::End(-7)).is_err());
        assert_eq!(file.seek(SeekFrom::End(-5)).unwrap(), 1);
        assert_eq!(file.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], &[2, 3]);
        assert!(file.read(&mut buf).is_err());
        assert!(signal.failed.load(Relaxed));
        assert!(!signal.finished.load(Relaxed));
    }
}

#[cfg(test)]
#[test]
fn local_codec_samples() -> Result<()> {
    let Some(files) = std::env::var_os("OMNI_CODEC_SAMPLES") else {
        return Ok(());
    };
    for path in std::env::split_paths(&files) {
        let file = File::open(&path)?;
        let bytes = file.metadata()?.len();
        let (mut decoder, start, duration) = decode(Box::new(file), bytes, 1.)?;
        assert_eq!(start, 1.);
        assert!(duration > 1.);
        assert!(decoder.by_ref().take(44100).any(|s| s.abs() > 0.0001));
        println!(
            "Decoded and seeked {} ({duration:.2}s)",
            path.extension().unwrap().to_string_lossy()
        );
    }
    Ok(())
}
