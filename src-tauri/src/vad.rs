//! Silence trimming (energy-based VAD with adaptive noise floor) + FLAC/WAV encoding.
use crate::audio::TARGET_RATE;

const FRAME: usize = (TARGET_RATE as usize) / 50; // 20 ms

pub struct Trimmed {
    pub samples: Vec<f32>,
    pub voiced_secs: f32,
}

/// Removes leading/trailing silence, keeps 250 ms padding. Returns voiced duration estimate.
pub fn trim_silence(samples: &[f32]) -> Trimmed {
    if samples.len() < FRAME * 5 {
        return Trimmed { samples: samples.to_vec(), voiced_secs: 0.0 };
    }
    let db: Vec<f32> = samples
        .chunks(FRAME)
        .map(|f| {
            let rms = (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt();
            20.0 * rms.max(1e-7).log10()
        })
        .collect();
    let mut sorted = db.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let floor = sorted[sorted.len() / 10];
    let p95 = sorted[(sorted.len() * 95) / 100];
    // Only reject truly dead/muted audio (generous -76 dB floor for quiet Windows mics)
    if p95 < -76.0 {
        return Trimmed { samples: Vec::new(), voiced_secs: 0.0 };
    }
    // Gentle threshold so quiet mics and soft sentence endings are never clipped
    let thr = (floor + 5.0).clamp(-70.0, -40.0).min(p95 - 6.0);
    let voiced: Vec<bool> = db.iter().map(|d| *d > thr).collect();
    let voiced_count = voiced.iter().filter(|v| **v).count();
    let first = voiced.iter().position(|v| *v);
    let last = voiced.iter().rposition(|v| *v);
    match (first, last) {
        (Some(f), Some(l)) => {
            let pad_start = 15; // 300 ms before speech
            let pad_end = 25;   // 500 ms after speech so trailing syllables stay intact
            let s = f.saturating_sub(pad_start) * FRAME;
            let e = ((l + 1 + pad_end) * FRAME).min(samples.len());
            Trimmed {
                samples: samples[s..e].to_vec(),
                voiced_secs: voiced_count as f32 * 0.02,
            }
        }
        _ => Trimmed {
            samples: samples.to_vec(),
            voiced_secs: samples.len() as f32 / TARGET_RATE as f32,
        },
    }
}

/// Gain that brings speech to ~-20 dBFS RMS. Based on the loudest 30% of 20 ms frames (the
/// speech, not the silence between words) and capped by the 99.9th-percentile sample so a single
/// click/pop can't block the boost — or let a boost clip real speech.
pub fn speech_gain(samples: &[f32]) -> f32 {
    if samples.len() < FRAME {
        return 1.0;
    }
    let mut frame_rms: Vec<f32> = samples
        .chunks(FRAME)
        .map(|f| (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt())
        .collect();
    frame_rms.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let top = &frame_rms[..(frame_rms.len() * 3 / 10).max(1)];
    let speech_rms = (top.iter().map(|r| r * r).sum::<f32>() / top.len() as f32).sqrt();
    let mut mags: Vec<f32> = samples.iter().map(|s| s.abs()).collect();
    let idx = (((mags.len() as f32) * 0.999) as usize).min(mags.len() - 1);
    let p999 = *mags.select_nth_unstable_by(idx, |a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)).1;
    if speech_rms <= 1e-6 {
        return 1.0;
    }
    let g = (0.1 / speech_rms).min(0.95 / p999.max(1e-6));
    g.clamp(1.0, 10.0)
}

fn to_i16(samples: &[f32]) -> Vec<i32> {
    let gain = speech_gain(samples);
    samples
        .iter()
        .map(|s| ((s * gain).clamp(-1.0, 1.0) * 32767.0) as i32)
        .collect()
}

pub fn encode_flac(samples: &[f32]) -> anyhow::Result<Vec<u8>> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let pcm = to_i16(samples);
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|e| anyhow::anyhow!("flac config: {:?}", e))?;
    let source = flacenc::source::MemSource::from_samples(&pcm, 1, 16, TARGET_RATE as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| anyhow::anyhow!("flac encode: {:?}", e))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| anyhow::anyhow!("flac write: {:?}", e))?;
    Ok(sink.as_slice().to_vec())
}

pub fn encode_wav(samples: &[f32]) -> anyhow::Result<Vec<u8>> {
    let pcm = to_i16(samples);
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TARGET_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::new(&mut cur, spec)?;
        for s in pcm {
            w.write_sample(s as i16)?;
        }
        w.finalize()?;
    }
    Ok(cur.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech_like(amp: f32, secs: f32) -> Vec<f32> {
        // 300 ms "words" separated by 150 ms near-silence
        let n = (TARGET_RATE as f32 * secs) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / TARGET_RATE as f32;
                let on = (t % 0.45) < 0.3;
                let v = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.7 + (2.0 * std::f32::consts::PI * 1100.0 * t).sin() * 0.3;
                if on { v * amp } else { v * amp * 0.01 }
            })
            .collect()
    }

    #[test]
    fn quiet_speech_is_boosted_even_with_a_click() {
        let mut x = speech_like(0.02, 3.0);
        x[1000] = 0.9; // one loud click
        let g = speech_gain(&x);
        assert!(g > 4.0, "gain {g}"); // old peak-based logic gave ~0.78 → no boost
    }

    #[test]
    fn loud_speech_is_left_alone() {
        let g = speech_gain(&speech_like(0.6, 3.0));
        assert!((g - 1.0).abs() < 1e-3, "gain {g}");
    }

    #[test]
    fn boost_never_clips_speech_peaks() {
        let x = speech_like(0.05, 3.0);
        let g = speech_gain(&x);
        let peak = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak * g <= 0.951, "peak after gain {}", peak * g);
    }
}
