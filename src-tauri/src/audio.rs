//! Microphone capture with cpal.
//! - Optional always-on stream (zero start latency) with a 300 ms pre-roll so the first syllable isn't lost.
//! - Downmix to mono f32 at device rate; resampled to 16 kHz on stop.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

pub const TARGET_RATE: u32 = 16_000;

struct Buf {
    recording: bool,
    samples: Vec<f32>,
    preroll: VecDeque<f32>,
    preroll_cap: usize,
}

struct Shared {
    buf: Mutex<Buf>,
    level: AtomicU32,
    sample_rate: AtomicU32,
    open: AtomicBool,
    broken: AtomicBool,
    device_name: Mutex<Option<String>>,
}

enum Ctl {
    Open(Option<String>, Sender<Result<(), String>>),
    Close,
}

pub struct Recorder {
    shared: Arc<Shared>,
    ctl: Sender<Ctl>,
    /// device requested by the user (None = system default)
    wanted: Mutex<Option<String>>,
}

pub fn list_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

fn default_device_name() -> Option<String> {
    cpal::default_host().default_input_device().and_then(|d| d.name().ok())
}

impl Recorder {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            buf: Mutex::new(Buf { recording: false, samples: Vec::new(), preroll: VecDeque::new(), preroll_cap: 0 }),
            level: AtomicU32::new(0),
            sample_rate: AtomicU32::new(48_000),
            open: AtomicBool::new(false),
            broken: AtomicBool::new(false),
            device_name: Mutex::new(None),
        });
        let (tx, rx) = channel::<Ctl>();
        let sh = shared.clone();
        // cpal::Stream is !Send on some platforms, so it lives on its own thread.
        std::thread::Builder::new()
            .name("goya-audio".into())
            .spawn(move || {
                let mut stream: Option<cpal::Stream> = None;
                while let Ok(msg) = rx.recv() {
                    match msg {
                        Ctl::Open(dev, reply) => {
                            stream = None;
                            sh.open.store(false, Ordering::SeqCst);
                            match build_stream(&sh, dev.as_deref()) {
                                Ok(s) => {
                                    stream = Some(s);
                                    sh.open.store(true, Ordering::SeqCst);
                                    sh.broken.store(false, Ordering::SeqCst);
                                    let _ = reply.send(Ok(()));
                                }
                                Err(e) => {
                                    log::error!("mic open failed: {e}");
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                        Ctl::Close => {
                            stream = None;
                            sh.open.store(false, Ordering::SeqCst);
                            *sh.device_name.lock() = None;
                        }
                    }
                }
                drop(stream);
            })
            .expect("audio thread");
        Self { shared, ctl: tx, wanted: Mutex::new(None) }
    }

    pub fn set_device(&self, dev: Option<String>) {
        *self.wanted.lock() = dev;
    }

    /// Opens the stream if needed (or if the default device changed). Blocking, usually < 300 ms.
    pub fn ensure_open(&self) -> Result<(), String> {
        let wanted = self.wanted.lock().clone();
        let target = wanted.clone().or_else(default_device_name);
        let current = self.shared.device_name.lock().clone();
        let healthy = self.shared.open.load(Ordering::SeqCst) && !self.shared.broken.load(Ordering::SeqCst);
        if healthy && current.is_some() && current == target {
            return Ok(());
        }
        let (tx, rx) = channel();
        self.ctl.send(Ctl::Open(wanted, tx)).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    pub fn close(&self) {
        let _ = self.ctl.send(Ctl::Close);
    }

    pub fn start(&self) -> Result<(), String> {
        self.ensure_open()?;
        let mut b = self.shared.buf.lock();
        b.samples.clear();
        let pre: Vec<f32> = b.preroll.drain(..).collect();
        b.samples.extend(pre);
        b.recording = true;
        Ok(())
    }

    /// Returns 16 kHz mono samples.
    pub fn stop(&self) -> Vec<f32> {
        let (raw, sr) = {
            let mut b = self.shared.buf.lock();
            b.recording = false;
            (std::mem::take(&mut b.samples), self.shared.sample_rate.load(Ordering::SeqCst))
        };
        resample(&raw, sr, TARGET_RATE)
    }

    pub fn cancel(&self) {
        let mut b = self.shared.buf.lock();
        b.recording = false;
        b.samples.clear();
    }

    pub fn is_recording(&self) -> bool {
        self.shared.buf.lock().recording
    }

    /// Recent RMS level in 0..1 (already perceptually scaled).
    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    pub fn elapsed_secs(&self) -> f32 {
        let b = self.shared.buf.lock();
        b.samples.len() as f32 / self.shared.sample_rate.load(Ordering::SeqCst).max(1) as f32
    }
}

fn build_stream(sh: &Arc<Shared>, dev: Option<&str>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = match dev {
        Some(name) => host
            .input_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.name().map(|n| n == name).unwrap_or(false))
            .or_else(|| host.default_input_device()),
        None => host.default_input_device(),
    }
    .ok_or("هیچ میکروفونی پیدا نشد")?;
    let name = device.name().ok();
    let cfg = device.default_input_config().map_err(|e| e.to_string())?;
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    sh.sample_rate.store(rate, Ordering::SeqCst);
    {
        let mut b = sh.buf.lock();
        b.preroll_cap = (rate as usize) * 3 / 10; // 300 ms
        b.preroll.clear();
    }
    *sh.device_name.lock() = name;
    let format = cfg.sample_format();
    let config: cpal::StreamConfig = cfg.into();

    let sh_err = sh.clone();
    let err_fn = move |e: cpal::StreamError| {
        log::error!("mic stream error: {e}");
        sh_err.broken.store(true, Ordering::SeqCst);
    };

    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let sh2 = sh.clone();
            device.build_input_stream(
                &config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let conv = $conv;
                    push_frames(&sh2, data.chunks(channels).map(|f| f.iter().map(|s| conv(*s)).sum::<f32>() / channels as f32));
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
        cpal::SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2147483648.0),
        cpal::SampleFormat::U16 => build!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn push_frames(sh: &Shared, frames: impl Iterator<Item = f32>) {
    let mut b = sh.buf.lock();
    let mut sum = 0.0f32;
    let mut n = 0usize;
    if b.recording {
        for s in frames {
            sum += s * s;
            n += 1;
            b.samples.push(s);
        }
    } else {
        let cap = b.preroll_cap;
        for s in frames {
            sum += s * s;
            n += 1;
            b.preroll.push_back(s);
        }
        while b.preroll.len() > cap {
            b.preroll.pop_front();
        }
    }
    drop(b);
    if n > 0 {
        let rms = (sum / n as f32).sqrt();
        // map roughly -60..0 dB to 0..1
        let db = 20.0 * rms.max(1e-6).log10();
        let lvl = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        sh.level.store(lvl.to_bits(), Ordering::Relaxed);
    }
}

/// Box-filter decimation / linear interpolation. Good enough for speech ASR, zero dependencies.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    if ratio > 1.0 {
        for i in 0..out_len {
            let start = (i as f64 * ratio) as usize;
            let end = (((i + 1) as f64 * ratio) as usize).min(input.len()).max(start + 1);
            let slice = &input[start..end];
            out.push(slice.iter().sum::<f32>() / slice.len() as f32);
        }
    } else {
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = input[idx];
            let b = *input.get(idx + 1).unwrap_or(&a);
            out.push(a + (b - a) * frac);
        }
    }
    out
}
