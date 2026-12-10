use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

const AUDIO_MAGIC: [u8; 2] = [0x4D, 0x41]; // "MA"
const AUDIO_HEADER_LEN: usize = 12;
/// 5ms at 48kHz stereo = 240 frames * 2 channels * 2 bytes = 960 bytes (< 1400B MTU, zero fragmentation).
const CHUNK_SAMPLES: usize = 480;
/// Cap jitter buffer to ~40ms of stereo 48kHz audio so latency stays ultra-low.
const MAX_JITTER_SAMPLES: usize = 4800;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioRouteMode {
    /// No network audio streaming (0% CPU / 0% network).
    LocalOnly,
    /// Capture this PC's system audio via WASAPI loopback and stream to peer's speaker.
    SendToPeer { target_speaker: String },
    /// Receive peer's system audio stream and play on this PC's chosen speaker.
    ReceiveFromPeer { local_speaker: String },
}

impl Default for AudioRouteMode {
    fn default() -> Self {
        Self::LocalOnly
    }
}

/// Encodes PCM i16 samples into a caller-provided stack buffer with zero heap allocation.
pub fn encode_audio_packet_into(
    seq: u32,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
    out: &mut [u8],
) -> usize {
    let total = AUDIO_HEADER_LEN + samples.len() * 2;
    debug_assert!(out.len() >= total);
    out[0..2].copy_from_slice(&AUDIO_MAGIC);
    out[2..6].copy_from_slice(&seq.to_le_bytes());
    out[6..10].copy_from_slice(&sample_rate.to_le_bytes());
    out[10..12].copy_from_slice(&channels.to_le_bytes());
    let mut off = AUDIO_HEADER_LEN;
    for &s in samples {
        let b = s.to_le_bytes();
        out[off] = b[0];
        out[off + 1] = b[1];
        off += 2;
    }
    total
}

/// Encodes PCM i16 samples into a compact UDP datagram.
pub fn encode_audio_packet(
    seq: u32,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
) -> Vec<u8> {
    let mut buf = vec![0u8; AUDIO_HEADER_LEN + samples.len() * 2];
    encode_audio_packet_into(seq, sample_rate, channels, samples, &mut buf);
    buf
}

/// Parses the audio header and returns `(seq, sample_rate, channels, pcm_payload_bytes)` with zero allocation.
pub fn decode_audio_header(bytes: &[u8]) -> Option<(u32, u32, u16, &[u8])> {
    if bytes.len() < AUDIO_HEADER_LEN || bytes[0..2] != AUDIO_MAGIC {
        return None;
    }
    let payload = &bytes[AUDIO_HEADER_LEN..];
    if payload.len() % 2 != 0 {
        return None;
    }
    let seq = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    let sample_rate = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
    let channels = u16::from_le_bytes([bytes[10], bytes[11]]);
    Some((seq, sample_rate, channels, payload))
}

/// Decodes a UDP audio datagram back into `(seq, sample_rate, channels, samples)`.
pub fn decode_audio_packet(bytes: &[u8]) -> Option<(u32, u32, u16, Vec<i16>)> {
    let (seq, sample_rate, channels, payload) = decode_audio_header(bytes)?;
    let mut samples = Vec::with_capacity(payload.len() / 2);
    for chunk in payload.chunks_exact(2) {
        samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Some((seq, sample_rate, channels, samples))
}

/// Manages optional low-latency WASAPI audio streaming over UDP.
/// When idle (`AudioRouteMode::LocalOnly`), holds zero active threads and zero streams.
pub struct AudioStreamer {
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    active_mode: AudioRouteMode,
}

impl AudioStreamer {
    pub fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
            active_mode: AudioRouteMode::LocalOnly,
        }
    }

    pub fn active_mode(&self) -> &AudioRouteMode {
        &self.active_mode
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.active_mode = AudioRouteMode::LocalOnly;
    }

    /// Starts streaming system audio (WASAPI loopback) to `peer_ip:audio_port`.
    pub fn start_sender(&mut self, peer_ip: Ipv4Addr, audio_port: u16, target_speaker: String) -> Result<()> {
        self.stop();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let target = SocketAddr::V4(SocketAddrV4::new(peer_ip, audio_port));

        let handle = std::thread::Builder::new()
            .name("mkc-audio-tx".to_string())
            .spawn(move || {
                if let Err(err) = run_loopback_sender(target, &stop_clone) {
                    eprintln!("[AUDIO TX] stopped: {err:#}");
                }
            })
            .context("failed to spawn audio sender thread")?;

        self.stop_flag = stop;
        self.worker = Some(handle);
        self.active_mode = AudioRouteMode::SendToPeer { target_speaker };
        Ok(())
    }

    /// Starts receiving UDP audio on `audio_port` and playing it on `local_speaker`.
    pub fn start_receiver(&mut self, audio_port: u16, local_speaker: String) -> Result<()> {
        self.stop();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let speaker_clone = local_speaker.clone();

        let handle = std::thread::Builder::new()
            .name("mkc-audio-rx".to_string())
            .spawn(move || {
                if let Err(err) = run_audio_receiver(audio_port, &speaker_clone, &stop_clone) {
                    eprintln!("[AUDIO RX] stopped: {err:#}");
                }
            })
            .context("failed to spawn audio receiver thread")?;

        self.stop_flag = stop;
        self.worker = Some(handle);
        self.active_mode = AudioRouteMode::ReceiveFromPeer { local_speaker };
        Ok(())
    }
}

impl Default for AudioStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioStreamer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loopback_sender(target: SocketAddr, stop: &AtomicBool) -> Result<()> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("no default output device for WASAPI loopback")?;
    let default_cfg = device
        .default_output_config()
        .context("failed to query default output config")?;

    let sample_rate = default_cfg.sample_rate().0;
    let channels = default_cfg.channels();
    let config: cpal::StreamConfig = default_cfg.clone().into();

    let sock = UdpSocket::bind("0.0.0.0:0").context("failed to bind audio TX socket")?;
    let _ = sock.set_nonblocking(true);

    let seq = Arc::new(std::sync::atomic::AtomicU32::new(0));
    struct AudioTxState {
        accum: Vec<i16>,
        pkt_buf: [u8; AUDIO_HEADER_LEN + CHUNK_SAMPLES * 2],
    }
    let tx_state = Arc::new(Mutex::new(AudioTxState {
        accum: Vec::with_capacity(CHUNK_SAMPLES * 4),
        pkt_buf: [0u8; AUDIO_HEADER_LEN + CHUNK_SAMPLES * 2],
    }));

    let flush_chunks = {
        let sock = sock.try_clone().context("failed to clone audio TX socket")?;
        let seq = Arc::clone(&seq);
        move |st: &mut AudioTxState| {
            let mut offset = 0usize;
            while st.accum.len() - offset >= CHUNK_SAMPLES {
                let s = seq.fetch_add(1, Ordering::Relaxed);
                let len = encode_audio_packet_into(
                    s,
                    sample_rate,
                    channels,
                    &st.accum[offset..offset + CHUNK_SAMPLES],
                    &mut st.pkt_buf,
                );
                let _ = sock.send_to(&st.pkt_buf[..len], target);
                offset += CHUNK_SAMPLES;
            }
            if offset > 0 {
                st.accum.drain(..offset);
            }
        }
    };

    // On Windows WASAPI, calling `build_input_stream` on an output device opens loopback capture!
    let stream = match default_cfg.sample_format() {
        cpal::SampleFormat::F32 => {
            let tx_state = Arc::clone(&tx_state);
            device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    if let Ok(mut st) = tx_state.lock() {
                        st.accum.extend(
                            data.iter()
                                .map(|&s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16),
                        );
                        flush_chunks(&mut st);
                    }
                },
                |err| eprintln!("[AUDIO TX] stream error: {err}"),
                None,
            )?
        }
        cpal::SampleFormat::I16 => {
            let tx_state = Arc::clone(&tx_state);
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    if let Ok(mut st) = tx_state.lock() {
                        st.accum.extend_from_slice(data);
                        flush_chunks(&mut st);
                    }
                },
                |err| eprintln!("[AUDIO TX] stream error: {err}"),
                None,
            )?
        }
        _ => anyhow::bail!("unsupported loopback sample format"),
    };

    stream.play().context("failed to start loopback stream")?;
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
    Ok(())
}

fn run_audio_receiver(audio_port: u16, speaker_name: &str, stop: &AtomicBool) -> Result<()> {
    let host = cpal::default_host();
    let device = host
        .output_devices()
        .ok()
        .and_then(|mut devs| {
            devs.find(|d| d.name().map(|n| n == speaker_name).unwrap_or(false))
        })
        .or_else(|| host.default_output_device())
        .context("no audio output device available")?;

    let default_cfg = device
        .default_output_config()
        .context("failed to query speaker output config")?;
    let config: cpal::StreamConfig = default_cfg.clone().into();

    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, audio_port))
        .with_context(|| format!("failed to bind audio RX UDP port {audio_port}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;

    let queue: Arc<Mutex<VecDeque<i16>>> = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_JITTER_SAMPLES)));
    let queue_play = Arc::clone(&queue);

    let stream = match default_cfg.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |out: &mut [f32], _| {
                if let Ok(mut q) = queue_play.lock() {
                    for sample in out.iter_mut() {
                        *sample = q
                            .pop_front()
                            .map(|s| s as f32 / i16::MAX as f32)
                            .unwrap_or(0.0);
                    }
                } else {
                    out.fill(0.0);
                }
            },
            |err| eprintln!("[AUDIO RX] playback error: {err}"),
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_output_stream(
            &config,
            move |out: &mut [i16], _| {
                if let Ok(mut q) = queue_play.lock() {
                    for sample in out.iter_mut() {
                        *sample = q.pop_front().unwrap_or(0);
                    }
                } else {
                    out.fill(0);
                }
            },
            |err| eprintln!("[AUDIO RX] playback error: {err}"),
            None,
        )?,
        _ => anyhow::bail!("unsupported output sample format"),
    };

    stream.play().context("failed to start audio playback")?;

    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Acquire) {
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some((_seq, _rate, _ch, payload)) = decode_audio_header(&buf[..n]) {
                if let Ok(mut q) = queue.lock() {
                    for chunk in payload.chunks_exact(2) {
                        q.push_back(i16::from_le_bytes([chunk[0], chunk[1]]));
                    }
                    while q.len() > MAX_JITTER_SAMPLES {
                        q.pop_front();
                    }
                }
            }
        }
    }

    drop(stream);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_packet_roundtrip() {
        let samples: Vec<i16> = vec![-12000, 0, 12000, 32767, -32768];
        let bytes = encode_audio_packet(42, 48000, 2, &samples);
        let (seq, rate, ch, decoded) = decode_audio_packet(&bytes).expect("decode audio");
        assert_eq!(seq, 42);
        assert_eq!(rate, 48000);
        assert_eq!(ch, 2);
        assert_eq!(decoded, samples);
    }
}
