use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

use ca::aggregate_device_keys as agg_keys;
use ca::sub_device_keys as sub_keys;
use cidre::{arc, av, cat, cf, core_audio as ca, ns, os};

/// Buffers handed back and forth between the IO proc and the main thread.
const POOL_SIZE: usize = 64;
/// Frames per buffer. An IO cycle is usually 512 frames or fewer.
const BUF_FRAMES: usize = 8192;
/// The most input buffers the IO proc reads: the microphone's, then the tap's.
const MAX_BUFFERS: usize = 16;

unsafe extern "C-unwind" {
    fn AudioDeviceDestroyIOProcID(device: ca::Device, proc_id: ca::DeviceIoProcId) -> os::Status;
}

/// One IO cycle of audio, as mono f32 at the capture's sample rate.
pub struct Chunk {
    /// The tapped apps.
    pub app: Vec<f32>,
    /// The microphone, as many frames as `app`; empty without a microphone.
    pub mic: Vec<f32>,
    /// When the first frame was captured, in host clock ticks, if Core Audio said.
    pub host_time: Option<u64>,
}

/// The microphone permission, which macOS keeps per app (the terminal app for a CLI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPermission {
    Granted,
    Denied,
    /// Not asked yet: macOS asks when the microphone is first used.
    NotAsked,
}

pub fn mic_permission() -> MicPermission {
    match av::CaptureDevice::authorization_status_for_media_type(av::MediaType::audio()) {
        Ok(av::AuthorizationStatus::Authorized) => MicPermission::Granted,
        Ok(av::AuthorizationStatus::NotDetermined) => MicPermission::NotAsked,
        _ => MicPermission::Denied,
    }
}

struct IoCtx {
    filled: mpsc::SyncSender<Chunk>,
    free: mpsc::Receiver<Chunk>,
    dropped_frames: Arc<AtomicU64>,
    /// How many input buffers come from the microphone, before the tap's; 0 without one.
    mic_buffers: usize,
}

/// A private mono tap on some processes, read through a private aggregate device, together
/// with the default input device when the microphone is recorded too.
pub struct Capture {
    started: Option<ca::hardware::StartedDevice<ca::AggregateDevice>>,
    proc_id: ca::DeviceIoProcId,
    // Owned by this struct, borrowed by the IO proc until the device is stopped.
    ctx: *mut IoCtx,
    tap: ca::TapGuard,
    processes: Vec<u32>,
    sample_rate: f64,
    mic_name: Option<String>,
    /// The Core Audio object of the input device recorded as the microphone.
    mic_device: Option<u32>,
    filled: mpsc::Receiver<Chunk>,
    free: mpsc::SyncSender<Chunk>,
    dropped_frames: Arc<AtomicU64>,
}

/// The default input device, as a sub device of the aggregate device.
struct Mic {
    device: u32,
    uid: arc::R<cf::String>,
    name: String,
    /// Channels of each of its input buffers.
    channels: Vec<u32>,
}

impl Mic {
    fn default_input() -> Result<Self, String> {
        let device = ca::System::default_input_device()
            .map_err(|e| format!("finding the default input device failed: {e:?}"))?;
        let uid = device
            .uid()
            .map_err(|e| format!("reading the input device UID failed: {e:?}"))?;
        let name = device
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| uid.to_string());
        let cfg = device
            .input_stream_cfg()
            .map_err(|e| format!("reading the inputs of {name} failed: {e:?}"))?;
        let channels: Vec<u32> = cfg.buffers()[..cfg.number_buffers()]
            .iter()
            .map(|buf| buf.number_channels)
            .collect();
        if channels.is_empty() || channels.iter().all(|&c| c == 0) {
            return Err(format!(
                "the default input device {name} has no input channels"
            ));
        }
        if channels.len() >= MAX_BUFFERS {
            return Err(format!(
                "the default input device {name} has {} input streams; up to {} are supported",
                channels.len(),
                MAX_BUFFERS - 1
            ));
        }
        Ok(Self {
            device: device.0.0,
            uid,
            name,
            channels,
        })
    }
}

/// The Core Audio object of the default input device now: a single property read.
pub fn default_input_device() -> Option<u32> {
    ca::System::default_input_device()
        .ok()
        .map(|d| d.0.0)
        .filter(|&id| id != 0)
}

impl Capture {
    /// Starts capturing the given Core Audio process objects, and the default input device
    /// when `with_mic` is set.
    pub fn start(processes: &[u32], with_mic: bool) -> Result<Self, String> {
        let ids: arc::R<ns::Array<ns::Number>> = processes.into();
        let mut desc = ca::TapDesc::with_mono_mixdown_of_processes(&ids);
        desc.set_private(true);
        desc.set_mute_behavior(ca::TapMuteBehavior::Unmuted);
        let tap = desc
            .create_process_tap()
            .map_err(|e| format!("creating the process tap failed: {e:?}"))?;

        let asbd = tap
            .asbd()
            .map_err(|e| format!("reading the tap format failed: {e:?}"))?;
        if asbd.format != cat::AudioFormat::LINEAR_PCM
            || !asbd.format_flags.contains(cat::AudioFormatFlags::IS_FLOAT)
            || asbd.bits_per_channel != 32
        {
            return Err(format!("unsupported tap format: {asbd:?}"));
        }

        let mic = with_mic.then(Mic::default_input).transpose()?;
        let agg_device = aggregate_device(&tap, mic.as_ref())?;
        // With a microphone, the aggregate device runs at the microphone's rate, and the tap
        // is resampled to it.
        let sample_rate = match &mic {
            None => asbd.sample_rate,
            Some(_) => agg_device
                .nominal_sample_rate()
                .map_err(|e| format!("reading the aggregate device rate failed: {e:?}"))?,
        };
        if !(8_000.0..=768_000.0).contains(&sample_rate) {
            return Err(format!("unsupported sample rate: {sample_rate} Hz"));
        }

        let (filled_tx, filled) = mpsc::sync_channel(POOL_SIZE);
        let (free, free_rx) = mpsc::sync_channel(POOL_SIZE);
        for _ in 0..POOL_SIZE {
            free.send(Chunk {
                app: Vec::with_capacity(BUF_FRAMES),
                mic: Vec::with_capacity(if mic.is_some() { BUF_FRAMES } else { 0 }),
                host_time: None,
            })
            .expect("the pool channel is open and has room");
        }
        let dropped_frames = Arc::new(AtomicU64::new(0));
        let ctx = Box::into_raw(Box::new(IoCtx {
            filled: filled_tx,
            free: free_rx,
            dropped_frames: Arc::clone(&dropped_frames),
            mic_buffers: mic.as_ref().map_or(0, |m| m.channels.len()),
        }));

        let proc_id = match agg_device.create_io_proc_id(io_proc, Some(unsafe { &mut *ctx })) {
            Ok(proc_id) => proc_id,
            Err(e) => {
                drop(agg_device);
                drop(unsafe { Box::from_raw(ctx) });
                return Err(format!("creating the IO proc failed: {e:?}"));
            }
        };
        let started = match ca::device_start(agg_device, Some(proc_id)) {
            Ok(started) => started,
            Err(e) => {
                // device_start dropped the aggregate device, and its IO proc with it.
                drop(unsafe { Box::from_raw(ctx) });
                return Err(format!("starting the aggregate device failed: {e:?}"));
            }
        };

        Ok(Self {
            started: Some(started),
            proc_id,
            ctx,
            tap,
            processes: processes.to_vec(),
            sample_rate,
            mic_device: mic.as_ref().map(|m| m.device),
            mic_name: mic.map(|m| m.name),
            filled,
            free,
            dropped_frames,
        })
    }

    pub fn processes(&self) -> &[u32] {
        &self.processes
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// The Core Audio object of the input device recorded as the microphone, if any.
    pub fn mic_device(&self) -> Option<u32> {
        self.mic_device
    }

    /// The name of the input device recorded as the microphone, if any.
    pub fn mic_name(&self) -> Option<&str> {
        self.mic_name.as_deref()
    }

    /// Swaps the tapped processes without stopping the device.
    pub fn set_processes(&mut self, processes: &[u32]) -> Result<(), String> {
        let mut desc = self
            .tap
            .desc()
            .map_err(|e| format!("reading the tap description failed: {e:?}"))?;
        let ids: arc::R<ns::Array<ns::Number>> = processes.into();
        desc.set_processes(&ids);
        self.tap
            .set_desc(desc)
            .map_err(|e| format!("updating the tap description failed: {e:?}"))?;
        self.processes = processes.to_vec();
        Ok(())
    }

    /// Waits up to `timeout` for the next chunk. Hand it back with [`Self::recycle`].
    pub fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Chunk, mpsc::RecvTimeoutError> {
        self.filled.recv_timeout(timeout)
    }

    pub fn recycle(&self, chunk: Chunk) {
        // The pool never holds more than POOL_SIZE buffers, so this does not block.
        let _ = self.free.try_send(chunk);
    }

    /// Frames lost since the last call because the main thread fell behind.
    pub fn take_dropped_frames(&self) -> u64 {
        self.dropped_frames.swap(0, Ordering::Relaxed)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(started) = self.started.take()
            && let Ok(agg_device) = started.stop()
        {
            let device: &ca::Device = &agg_device;
            let _ = unsafe { AudioDeviceDestroyIOProcID(ca::Device(device.0), self.proc_id) };
        }
        // The device is stopped and destroyed, so the IO proc no longer uses the context.
        drop(unsafe { Box::from_raw(self.ctx) });
    }
}

/// A private aggregate device made of the tap and, if given, the microphone. Without a
/// microphone the tap is its only member, so that its only input is the tap's stream (a sub
/// device would add its own inputs, such as a headset's microphone). With one, the
/// microphone's inputs come first and the tap's last; the microphone is the clock, and the
/// tap is drift-compensated to it.
fn aggregate_device(tap: &ca::Tap, mic: Option<&Mic>) -> Result<ca::AggregateDevice, String> {
    let tap_uid = tap
        .uid()
        .map_err(|e| format!("reading the tap UID failed: {e:?}"))?;

    let sub_tap = cf::DictionaryOf::with_keys_values(
        &[sub_keys::uid(), sub_keys::drift_compensation()],
        &[
            tap_uid.as_type_ref(),
            if mic.is_some() {
                cf::Boolean::value_true()
            } else {
                cf::Boolean::value_false()
            },
        ],
    );
    let sub_mic = mic.map(|mic| {
        cf::DictionaryOf::with_keys_values(&[sub_keys::uid()], &[mic.uid.as_type_ref()])
    });
    let sub_devices: arc::R<cf::ArrayOf<cf::DictionaryOf<cf::String, cf::Type>>> = match &sub_mic {
        Some(sub_mic) => cf::ArrayOf::from_slice(&[sub_mic.as_ref()]),
        None => cf::ArrayOf::from_slice(&[]),
    };
    let uid = cf::Uuid::new().to_cf_string();
    let taps = cf::ArrayOf::from_slice(&[sub_tap.as_ref()]);
    let keys = [
        agg_keys::is_private(),
        agg_keys::is_stacked(),
        agg_keys::tap_auto_start(),
        agg_keys::name(),
        agg_keys::uid(),
        agg_keys::sub_device_list(),
        agg_keys::tap_list(),
    ];
    let desc = match mic {
        None => cf::DictionaryOf::with_keys_values(
            &keys,
            &[
                cf::Boolean::value_true().as_type_ref(),
                cf::Boolean::value_false(),
                cf::Boolean::value_true(),
                cf::str!(c"audiotail"),
                &uid,
                &sub_devices,
                &taps,
            ],
        ),
        Some(mic) => {
            let [k0, k1, k2, k3, k4, k5, k6] = keys;
            cf::DictionaryOf::with_keys_values(
                &[k0, k1, k2, k3, k4, k5, k6, agg_keys::main_sub_device()],
                &[
                    cf::Boolean::value_true().as_type_ref(),
                    cf::Boolean::value_false(),
                    // Waiting for the apps' first sound would hold back the microphone too.
                    cf::Boolean::value_false(),
                    cf::str!(c"audiotail"),
                    &uid,
                    &sub_devices,
                    &taps,
                    mic.uid.as_type_ref(),
                ],
            )
        }
    };
    let agg_device = ca::AggregateDevice::with_desc(&desc)
        .map_err(|e| format!("creating the aggregate device failed: {e:?}"))?;

    let inputs = agg_device
        .input_stream_cfg()
        .map_err(|e| format!("reading the aggregate device inputs failed: {e:?}"))?;
    let channels: Vec<u32> = inputs.buffers()[..inputs.number_buffers()]
        .iter()
        .map(|buf| buf.number_channels)
        .collect();
    let mut expected = mic.map_or_else(Vec::new, |m| m.channels.clone());
    expected.push(1);
    if channels != expected {
        return Err(format!(
            "expected the aggregate device inputs to have {expected:?} channels \
             (the microphone's, then the tap's), but they have {channels:?}"
        ));
    }
    Ok(agg_device)
}

/// Runs on Core Audio's real-time thread: copies the tap's samples, and the microphone's mixed
/// down to mono, into a pooled chunk and hands it to the main thread, without blocking or
/// allocating.
extern "C" fn io_proc(
    _device: ca::Device,
    _now: &cat::AudioTimeStamp,
    input_data: &cat::AudioBufList<MAX_BUFFERS>,
    input_time: &cat::AudioTimeStamp,
    _output_data: &mut cat::AudioBufList<1>,
    _output_time: &cat::AudioTimeStamp,
    ctx: Option<&mut IoCtx>,
) -> os::Status {
    let Some(ctx) = ctx else {
        return Default::default();
    };
    // The layout was checked when the aggregate device was created.
    let tap_index = ctx.mic_buffers;
    if input_data.number_buffers as usize != tap_index + 1 {
        return Default::default();
    }
    let Some(tap) = buffer_samples(&input_data.buffers[tap_index]) else {
        return Default::default();
    };
    let frames = tap.samples.len() / tap.channels;

    let Ok(mut chunk) = ctx.free.try_recv() else {
        ctx.dropped_frames
            .fetch_add(frames as u64, Ordering::Relaxed);
        return Default::default();
    };
    chunk.app.clear();
    chunk.mic.clear();
    let host_time_valid = input_time.flags.0 & cat::AudioTimeStampFlags::HOST_TIME_VALID.0 != 0;
    chunk.host_time = host_time_valid.then_some(input_time.host_time);
    let kept = frames.min(chunk.app.capacity());
    chunk
        .app
        .extend(tap.samples.iter().step_by(tap.channels).take(kept));
    if tap_index > 0 {
        mix_down_mic(&input_data.buffers[..tap_index], kept, &mut chunk.mic);
    }
    let mut dropped = frames - kept;
    if let Err(mpsc::TrySendError::Full(chunk) | mpsc::TrySendError::Disconnected(chunk)) =
        ctx.filled.try_send(chunk)
    {
        dropped += kept;
        // Keep the buffers out of the pool rather than freeing them on this thread.
        std::mem::forget(chunk);
    }
    if dropped > 0 {
        ctx.dropped_frames
            .fetch_add(dropped as u64, Ordering::Relaxed);
    }
    Default::default()
}

struct BufferSamples<'a> {
    samples: &'a [f32],
    channels: usize,
}

fn buffer_samples(buf: &cat::AudioBuf) -> Option<BufferSamples<'_>> {
    if buf.data.is_null() {
        return None;
    }
    // SAFETY: the aggregate device's format is f32, and `data` holds `data_bytes_size` bytes.
    let samples = unsafe {
        std::slice::from_raw_parts(
            buf.data.cast::<f32>(),
            buf.data_bytes_size as usize / size_of::<f32>(),
        )
    };
    Some(BufferSamples {
        samples,
        channels: buf.number_channels.max(1) as usize,
    })
}

/// Appends `frames` frames of the microphone's buffers as the mean of all their channels;
/// frames a buffer lacks count as silence.
fn mix_down_mic(buffers: &[cat::AudioBuf], frames: usize, out: &mut Vec<f32>) {
    out.resize(frames, 0.0);
    let mut total_channels = 0;
    for buf in buffers {
        let Some(mic) = buffer_samples(buf) else {
            continue;
        };
        total_channels += mic.channels;
        for (frame, value) in mic.samples.chunks_exact(mic.channels).zip(out.iter_mut()) {
            *value += frame.iter().sum::<f32>();
        }
    }
    if total_channels > 1 {
        let scale = 1.0 / total_channels as f32;
        for value in out.iter_mut() {
            *value *= scale;
        }
    }
}
