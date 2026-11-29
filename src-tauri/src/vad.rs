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

fn to_i16(samples: &[f32]) -> Vec<i32> {
    // peak normalisation helps quiet laptop/headset microphones on Windows
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let gain = if peak > 0.0 && peak < 0.5 { (0.7 / peak).min(16.0) } else { 1.0 };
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
