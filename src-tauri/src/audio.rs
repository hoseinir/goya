//! Microphone capture with cpal.
//! - Optional always-on stream (zero start latency) with a 300 ms pre-roll so the first syllable isn't lost.
//! - Smart multichannel downmix (selects highest-energy channel on stereo/array mics to avoid phase cancellation
//!   and mono-in-stereo attenuation on Windows USB/headset mics); resampled to 16 kHz on stop.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const TARGET_RATE: u32 = 16_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Buf {
    recording: bool,
    samples: Vec<f32>,
    preroll: VecDeque<f32>,
    preroll_cap: usize,
}

struct Shared {
    buf: Mutex<Buf>,
    level: AtomicU32,
    noise_floor: AtomicU32,
    sample_rate: AtomicU32,
    open: AtomicBool,
    broken: AtomicBool,
    callbacks: AtomicU64,
    last_callback_ms: AtomicU64,
    device_name: Mutex<Option<String>>,
}

enum Ctl {
    Open(Option<String>, Sender<Result<(), String>>),
    ListDevices(Sender<Vec<String>>),
    Close,
}

pub struct Recorder {
    shared: Arc<Shared>,
    ctl: Sender<Ctl>,
    /// device requested by the user (None = system default)
    wanted: Mutex<Option<String>>,
}

fn list_devices_on_audio_thread() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .and_then(|d| d.name().ok())
}

impl Recorder {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            buf: Mutex::new(Buf {
                recording: false,
                samples: Vec::new(),
                preroll: VecDeque::new(),
                preroll_cap: 0,
            }),
            level: AtomicU32::new(0),
            noise_floor: AtomicU32::new(0.0025_f32.to_bits()),
            sample_rate: AtomicU32::new(48_000),
            open: AtomicBool::new(false),
            broken: AtomicBool::new(false),
            callbacks: AtomicU64::new(0),
            last_callback_ms: AtomicU64::new(0),
            device_name: Mutex::new(None),
        });
        let (tx, rx) = channel::<Ctl>();
        let sh = shared.clone();
        // cpal::Stream is !Send on some platforms (and WASAPI uses thread-local COM),
        // so it lives exclusively on its own dedicated thread.
        std::thread::Builder::new()
            .name("goya-audio".into())
            .spawn(move || {
                let mut stream: Option<cpal::Stream> = None;
                while let Ok(msg) = rx.recv() {
                    match msg {
                        Ctl::Open(dev, reply) => {
                            let target = dev.clone().or_else(default_device_name);
                            let current = sh.device_name.lock().clone();
                            let last_cb = sh.last_callback_ms.load(Ordering::Relaxed);
                            // On Windows WASAPI, sleep/wake or USB unplug can silently stop callbacks without firing err_fn.
                            // Require a fresh callback within the last 1.5s to consider an existing stream healthy.
                            let fresh = last_cb > 0 && now_ms().saturating_sub(last_cb) < 1500;
                            let healthy = sh.open.load(Ordering::SeqCst)
                                && !sh.broken.load(Ordering::SeqCst)
                                && sh.callbacks.load(Ordering::Relaxed) > 0
                                && fresh;
                            if healthy && current.is_some() && current == target {
                                let _ = reply.send(Ok(()));
                                continue;
                            }
                            stream = None;
                            sh.open.store(false, Ordering::SeqCst);
                            sh.callbacks.store(0, Ordering::Relaxed);
                            sh.last_callback_ms.store(0, Ordering::Relaxed);
                            sh.level.store(0, Ordering::Relaxed);
                            sh.noise_floor.store(0.0018_f32.to_bits(), Ordering::Relaxed);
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
                        Ctl::ListDevices(reply) => {
                            let list = std::panic::catch_unwind(list_devices_on_audio_thread)
                                .unwrap_or_default();
                            let _ = reply.send(list);
                        }
                        Ctl::Close => {
                            stream = None;
                            sh.open.store(false, Ordering::SeqCst);
                            sh.callbacks.store(0, Ordering::Relaxed);
                            sh.level.store(0, Ordering::Relaxed);
                            *sh.device_name.lock() = None;
                        }
                    }
                }
                drop(stream);
            })
            .expect("audio thread");
        Self {
            shared,
            ctl: tx,
            wanted: Mutex::new(None),
        }
    }

    pub fn set_device(&self, dev: Option<String>) {
        *self.wanted.lock() = dev;
    }

    /// Enumerates input devices on the dedicated audio thread (keeps WASAPI COM single-apartment & hot-plug safe).
    pub fn list_devices(&self) -> Vec<String> {
        let (tx, rx) = channel();
        if self.ctl.send(Ctl::ListDevices(tx)).is_err() {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    /// Opens the stream if needed (or if the default device changed / stalled).
    pub fn ensure_open(&self) -> Result<(), String> {
        let wanted = self.wanted.lock().clone();
        let (tx, rx) = channel();
        self.ctl
            .send(Ctl::Open(wanted, tx))
            .map_err(|e| e.to_string())?;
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
            (
                std::mem::take(&mut b.samples),
                self.shared.sample_rate.load(Ordering::SeqCst),
            )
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

    pub fn is_open(&self) -> bool {
        self.shared.open.load(Ordering::Relaxed)
    }

    pub fn callbacks(&self) -> u64 {
        self.shared.callbacks.load(Ordering::Relaxed)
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

fn pick_input_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, String> {
    if let Ok(cfg) = device.default_input_config() {
        return Ok(cfg);
    }
    // Fallback for Windows drivers that fail GetMixFormat or report unusual default configs
    let mut configs = device
        .supported_input_configs()
        .map_err(|e| format!("supported_input_configs: {e}"))?;
    let best = configs
        .next()
        .ok_or_else(|| "هیچ فرمت صوتی پشتیبانی‌شده‌ای برای میکروفون پیدا نشد".to_string())?;
    let rate = best
        .try_with_sample_rate(cpal::SampleRate(48_000))
        .or_else(|| best.try_with_sample_rate(cpal::SampleRate(44_100)))
        .or_else(|| best.try_with_sample_rate(cpal::SampleRate(16_000)))
        .unwrap_or_else(|| best.with_max_sample_rate());
    Ok(rate)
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
    let cfg = pick_input_config(&device)?;
    let channels = (cfg.channels() as usize).max(1);
    let rate = cfg.sample_rate().0;
    let format = cfg.sample_format();
    log::info!("mic opening: {:?} rate={}Hz ch={} fmt={:?}", name, rate, channels, format);

    sh.sample_rate.store(rate, Ordering::SeqCst);
    {
        let mut b = sh.buf.lock();
        b.preroll_cap = (rate as usize) * 3 / 10; // 300 ms
        b.preroll.clear();
    }
    *sh.device_name.lock() = name;
    let config: cpal::StreamConfig = cfg.into();

    let sh_err = sh.clone();
    let err_fn = move |e: cpal::StreamError| {
        log::error!("mic stream error: {e}");
        sh_err.broken.store(true, Ordering::SeqCst);
    };

    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let sh2 = sh.clone();
            // Per-channel energy (slow EMA) + hysteresis: stick to one channel and only switch
            // when another is clearly louder (> 2× energy, ~3 dB) for a while. Re-picking every
            // callback could flip channels mid-word and splice two signals together (clicks).
            let mut ema = vec![0.0f32; channels];
            let mut cur_ch = 0usize;
            device.build_input_stream(
                &config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let conv = $conv;
                    if channels == 1 {
                        push_frames(&sh2, data.iter().map(|&s| conv(s)));
                    } else {
                        let frames = (data.len() / channels).max(1) as f32;
                        for ch in 0..channels {
                            let e: f32 = data
                                .chunks_exact(channels)
                                .map(|f| {
                                    let v = conv(f[ch]);
                                    v * v
                                })
                                .sum::<f32>()
                                / frames;
                            ema[ch] = if ema[ch] == 0.0 { e } else { ema[ch] * 0.9 + e * 0.1 };
                        }
                        let (best, best_e) = ema
                            .iter()
                            .enumerate()
                            .fold((0usize, -1.0f32), |b, (i, &e)| if e > b.1 { (i, e) } else { b });
                        if best != cur_ch && best_e > ema[cur_ch] * 2.0 {
                            cur_ch = best;
                        }
                        let c = cur_ch;
                        push_frames(&sh2, data.chunks_exact(channels).map(|f| conv(f[c])));
                    }
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
        cpal::SampleFormat::F64 => build!(f64, |s: f64| s as f32),
        cpal::SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2147483648.0),
        cpal::SampleFormat::U16 => build!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0),
        cpal::SampleFormat::I8 => build!(i8, |s: i8| s as f32 / 128.0),
        cpal::SampleFormat::U8 => build!(u8, |s: u8| (s as f32 - 128.0) / 128.0),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn push_frames(sh: &Shared, frames: impl Iterator<Item = f32>) {
    sh.callbacks.fetch_add(1, Ordering::Relaxed);
    sh.last_callback_ms.store(now_ms(), Ordering::Relaxed);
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
        // Gentle adaptive noise floor so quiet room stays calm while even soft speech responds sensitively
        let mut floor = f32::from_bits(sh.noise_floor.load(Ordering::Relaxed));
        if !floor.is_finite() || floor <= 0.0 {
            floor = 0.0018;
        }
        if rms < floor {
            floor = (floor * 0.85 + rms * 0.15).max(0.0003);
        } else if rms < floor * 2.2 {
            floor = (floor * 0.997 + rms * 0.003).min(0.009);
        }
        sh.noise_floor.store(floor.to_bits(), Ordering::Relaxed);

        let gate = (floor * 1.22).max(0.0009);
        let raw_lvl = if rms <= gate {
            0.0
        } else {
            let excess = rms - gate;
            // High-sensitivity speech curve: -58..-18 dB above floor -> 0..1 with soft perceptual boost
            let db = 20.0 * excess.max(1e-6).log10();
            let norm = ((db + 58.0) / 40.0).clamp(0.0, 1.0);
            norm.powf(0.68)
        };

        let prev = f32::from_bits(sh.level.load(Ordering::Relaxed));
        let prev = if prev.is_finite() { prev } else { 0.0 };
        let smoothed = if raw_lvl >= prev {
            prev * 0.30 + raw_lvl * 0.70
        } else {
            prev * 0.74 + raw_lvl * 0.26
        };
        let out = if smoothed < 0.01 { 0.0 } else { smoothed };
        sh.level.store(out.to_bits(), Ordering::Relaxed);
    }
}

/// Band-limited resampling (windowed-sinc, Blackman window) for downsampling, linear
/// interpolation for the rare upsampling case. The previous box-filter averaged ~3 samples,
/// which barely attenuates 8–24 kHz content (fans, hiss, sibilance) so it aliased back into the
/// speech band the ASR model hears.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    if ratio <= 1.0 {
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = input[idx];
            let b = *input.get(idx + 1).unwrap_or(&a);
            out.push(a + (b - a) * frac);
        }
        return out;
    }
    // Low-pass at ~92% of the output Nyquist, expressed in cycles per input sample.
    // Kernel weights are precomputed for PHASES fractional offsets (polyphase table) so a
    // 60 s recording resamples in a few ms instead of evaluating sin/cos per tap.
    const PHASES: usize = 128;
    let fc = 0.5 / ratio * 0.92;
    let half = (8.0 * ratio).ceil() as isize; // taps on each side
    let taps = (2 * half + 2) as usize; // k = floor(pos) - half ..= floor(pos) + half + 1
    let win_len = (half + 1) as f64;
    let pi = std::f64::consts::PI;
    let mut table = vec![0.0f32; PHASES * taps];
    for ph in 0..PHASES {
        let frac = ph as f64 / PHASES as f64;
        let row = &mut table[ph * taps..(ph + 1) * taps];
        let mut sum = 0.0f64;
        let mut tmp = vec![0.0f64; taps];
        for (j, w_out) in tmp.iter_mut().enumerate() {
            let t = (j as isize - half) as f64 - frac; // input index minus exact position
            let x = 2.0 * fc * t;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { (pi * x).sin() / (pi * x) };
            let u = (t / win_len + 1.0) * 0.5;
            let w = if (0.0..=1.0).contains(&u) {
                0.42 - 0.5 * (2.0 * pi * u).cos() + 0.08 * (4.0 * pi * u).cos()
            } else {
                0.0
            };
            *w_out = sinc * w;
            sum += *w_out;
        }
        for (r, v) in row.iter_mut().zip(tmp) {
            *r = (v / sum) as f32; // unity DC gain
        }
    }
    let n = input.len() as isize;
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let base = pos.floor() as isize;
        let ph = (((pos - base as f64) * PHASES as f64) as usize).min(PHASES - 1);
        let row = &table[ph * taps..(ph + 1) * taps];
        let start = base - half;
        let mut acc = 0.0f32;
        if start >= 0 && start + taps as isize <= n {
            let seg = &input[start as usize..start as usize + taps];
            for (x, h) in seg.iter().zip(row) {
                acc += x * h;
            }
        } else {
            for (j, h) in row.iter().enumerate() {
                let k = start + j as isize;
                if (0..n).contains(&k) {
                    acc += input[k as usize] * h;
                }
            }
        }
        out.push(acc);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        let m = &x[x.len() / 10..x.len() * 9 / 10]; // ignore edges
        (m.iter().map(|v| v * v).sum::<f32>() / m.len() as f32).sqrt()
    }

    #[test]
    fn speech_band_passes() {
        for (f, from) in [(300.0, 48_000), (1000.0, 48_000), (3000.0, 44_100), (6000.0, 48_000)] {
            let out = resample(&tone(f, from, 1.0), from, 16_000);
            let r = rms(&out) / (0.5 / 2f32.sqrt());
            assert!((0.9..1.1).contains(&r), "{f} Hz @ {from}: gain {r}");
        }
    }

    #[test]
    fn fast_enough_for_long_recordings() {
        let x = tone(440.0, 48_000, 60.0);
        let t = std::time::Instant::now();
        let out = resample(&x, 48_000, 16_000);
        assert_eq!(out.len(), 960_000);
        let x2 = tone(440.0, 44_100, 60.0);
        let _ = resample(&x2, 44_100, 16_000);
        println!("resample 2×60 s took {} ms", t.elapsed().as_millis());
    }

    #[test]
    fn high_frequencies_do_not_alias() {
        // 10 kHz and 14 kHz are above the 8 kHz output Nyquist: they must be removed, not folded
        // into the speech band at 6 / 2 kHz.
        for (f, from) in [(10_000.0, 48_000), (14_000.0, 48_000), (12_000.0, 44_100)] {
            let out = resample(&tone(f, from, 1.0), from, 16_000);
            let db = 20.0 * (rms(&out) / (0.5 / 2f32.sqrt())).max(1e-6).log10();
            assert!(db < -40.0, "{f} Hz @ {from} leaked at {db:.1} dB");
        }
    }
}
