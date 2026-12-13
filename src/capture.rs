use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

use ca::aggregate_device_keys as agg_keys;
use ca::sub_device_keys as sub_keys;
use cidre::{arc, cat, cf, core_audio as ca, ns, os};

/// Buffers handed back and forth between the IO proc and the main thread.
const POOL_SIZE: usize = 64;
/// Frames per buffer. An IO cycle is usually 512 frames or fewer.
const BUF_FRAMES: usize = 8192;

unsafe extern "C-unwind" {
    fn AudioDeviceDestroyIOProcID(device: ca::Device, proc_id: ca::DeviceIoProcId) -> os::Status;
}

struct IoCtx {
    filled: mpsc::SyncSender<Vec<f32>>,
    free: mpsc::Receiver<Vec<f32>>,
    dropped_frames: Arc<AtomicU64>,
}

/// A private mono tap on some processes, read through a private aggregate device.
pub struct Capture {
    started: Option<ca::hardware::StartedDevice<ca::AggregateDevice>>,
    proc_id: ca::DeviceIoProcId,
    // Owned by this struct, borrowed by the IO proc until the device is stopped.
    ctx: *mut IoCtx,
    tap: ca::TapGuard,
    processes: Vec<u32>,
    sample_rate: f64,
    filled: mpsc::Receiver<Vec<f32>>,
    free: mpsc::SyncSender<Vec<f32>>,
    dropped_frames: Arc<AtomicU64>,
}

impl Capture {
    /// Starts capturing the given Core Audio process objects.
    pub fn start(processes: &[u32]) -> Result<Self, String> {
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
            || !(8_000.0..=768_000.0).contains(&asbd.sample_rate)
        {
            return Err(format!("unsupported tap format: {asbd:?}"));
        }

        let agg_device = aggregate_device(&tap)?;

        let (filled_tx, filled) = mpsc::sync_channel(POOL_SIZE);
        let (free, free_rx) = mpsc::sync_channel(POOL_SIZE);
        for _ in 0..POOL_SIZE {
            free.send(Vec::with_capacity(BUF_FRAMES))
                .expect("the pool channel is open and has room");
        }
        let dropped_frames = Arc::new(AtomicU64::new(0));
        let ctx = Box::into_raw(Box::new(IoCtx {
            filled: filled_tx,
            free: free_rx,
            dropped_frames: Arc::clone(&dropped_frames),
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
            sample_rate: asbd.sample_rate,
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

    /// Waits up to `timeout` for the next mono f32 chunk. Hand it back with [`Self::recycle`].
    pub fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<f32>, mpsc::RecvTimeoutError> {
        self.filled.recv_timeout(timeout)
    }

    pub fn recycle(&self, chunk: Vec<f32>) {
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

/// A private aggregate device whose only member is the tap, so that its only input is the
/// tap's stream. A sub device would add its own inputs, such as a headset's microphone.
fn aggregate_device(tap: &ca::Tap) -> Result<ca::AggregateDevice, String> {
    let tap_uid = tap
        .uid()
        .map_err(|e| format!("reading the tap UID failed: {e:?}"))?;

    let sub_tap = cf::DictionaryOf::with_keys_values(&[sub_keys::uid()], &[tap_uid.as_type_ref()]);
    let no_sub_devices: arc::R<cf::ArrayOf<cf::DictionaryOf<cf::String, cf::Type>>> =
        cf::ArrayOf::from_slice(&[]);
    let desc = cf::DictionaryOf::with_keys_values(
        &[
            agg_keys::is_private(),
            agg_keys::is_stacked(),
            agg_keys::tap_auto_start(),
            agg_keys::name(),
            agg_keys::uid(),
            agg_keys::sub_device_list(),
            agg_keys::tap_list(),
        ],
        &[
            cf::Boolean::value_true().as_type_ref(),
            cf::Boolean::value_false(),
            cf::Boolean::value_true(),
            cf::str!(c"audiotail"),
            &cf::Uuid::new().to_cf_string(),
            &no_sub_devices,
            &cf::ArrayOf::from_slice(&[sub_tap.as_ref()]),
        ],
    );
    let agg_device = ca::AggregateDevice::with_desc(&desc)
        .map_err(|e| format!("creating the aggregate device failed: {e:?}"))?;

    let inputs = agg_device
        .input_stream_cfg()
        .map_err(|e| format!("reading the aggregate device inputs failed: {e:?}"))?;
    let channels: Vec<u32> = inputs.buffers()[..inputs.number_buffers()]
        .iter()
        .map(|buf| buf.number_channels)
        .collect();
    if channels != [1] {
        return Err(format!(
            "expected the aggregate device to have one mono input (the tap), \
             but its inputs have {channels:?} channels"
        ));
    }
    Ok(agg_device)
}

/// Runs on Core Audio's real-time thread: copies the tap's samples into a pooled buffer and
/// hands it to the main thread, without blocking or allocating.
extern "C" fn io_proc(
    _device: ca::Device,
    _now: &cat::AudioTimeStamp,
    input_data: &cat::AudioBufList<1>,
    _input_time: &cat::AudioTimeStamp,
    _output_data: &mut cat::AudioBufList<1>,
    _output_time: &cat::AudioTimeStamp,
    ctx: Option<&mut IoCtx>,
) -> os::Status {
    let Some(ctx) = ctx else {
        return Default::default();
    };
    // The aggregate device's only input is the tap (checked when it is created).
    if input_data.number_buffers != 1 {
        return Default::default();
    }
    let buf = &input_data.buffers[0];
    if buf.data.is_null() {
        return Default::default();
    }
    // SAFETY: the tap format is f32, and `data` holds `data_bytes_size` bytes.
    let samples = unsafe {
        std::slice::from_raw_parts(
            buf.data.cast::<f32>(),
            buf.data_bytes_size as usize / size_of::<f32>(),
        )
    };
    let channels = buf.number_channels.max(1) as usize;
    let frames = samples.len() / channels;

    let Ok(mut chunk) = ctx.free.try_recv() else {
        ctx.dropped_frames
            .fetch_add(frames as u64, Ordering::Relaxed);
        return Default::default();
    };
    chunk.clear();
    let kept = frames.min(chunk.capacity());
    chunk.extend(samples.iter().step_by(channels).take(kept));
    let mut dropped = frames - kept;
    if let Err(mpsc::TrySendError::Full(chunk) | mpsc::TrySendError::Disconnected(chunk)) =
        ctx.filled.try_send(chunk)
    {
        dropped += kept;
        // Keep the buffer out of the pool rather than freeing it on this thread.
        std::mem::forget(chunk);
    }
    if dropped > 0 {
        ctx.dropped_frames
            .fetch_add(dropped as u64, Ordering::Relaxed);
    }
    Default::default()
}
