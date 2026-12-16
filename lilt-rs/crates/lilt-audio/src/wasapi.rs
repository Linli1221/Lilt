use std::time::Duration;

use crate::error::{AudioError, Result};

pub const MIN_SAMPLE_RATE: u32 = 8_000;
pub const MAX_SAMPLE_RATE: u32 = 384_000;
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasapiMode {
    /// Try WASAPI exclusive mode at the native track rate (up to 384 kHz) and
    /// automatically fall back to shared mode at the device mix rate.
    ExclusiveWithSharedFallback,
    /// Use WASAPI shared mode at the device mix rate (resampling via `rubato` Sinc when needed).
    Shared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceSampleFormat {
    F32,
    I32,
    I24In32,
    I16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub sample_format: DeviceSampleFormat,
    pub exclusive: bool,
    pub buffer_frames: u32,
    pub block_frames: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct AudioOutputConfig {
    pub mode: WasapiMode,
    pub buffer_duration: Duration,
    pub pre_roll: bool,
}

impl Default for AudioOutputConfig {
    fn default() -> Self {
        Self {
            mode: WasapiMode::Shared,
            buffer_duration: Duration::from_millis(80),
            pre_roll: true,
        }
    }
}

/// Errors that indicate the audio session should reopen the output device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceWriteStatus {
    Ok,
    DefaultDeviceChanged,
    DeviceLost,
}

/// Abstraction over an open audio output device (WASAPI on Windows or mock in tests).
pub trait AudioDevice: Send {
    fn format(&self) -> DeviceFormat;
    fn current_padding_frames(&self) -> u32;
    /// Waits for space in the device buffer and asks `fill_f32` to populate an interleaved
    /// stereo `f32` buffer of up to `block_frames` frames. Must remain allocation-free on
    /// the hot path when using pre-allocated scratch buffers.
    fn write_frames_with(
        &mut self,
        scratch_f32: &mut [f32],
        fill_f32: &mut dyn FnMut(&mut [f32]) -> usize,
    ) -> Result<DeviceWriteStatus>;
    fn drain(&mut self, timeout: Duration) -> Result<()>;
    fn close(&mut self);
}

pub trait AudioDeviceFactory: Send + Sync {
    fn open_device(&self, wanted_rate: u32, config: &AudioOutputConfig) -> Result<Box<dyn AudioDevice>>;
}

/// Selects a candidate target sample rate clamped to the supported `[8 kHz, 384 kHz]` range.
pub fn clamp_sample_rate(rate: u32) -> u32 {
    if rate == 0 {
        DEFAULT_SAMPLE_RATE
    } else {
        rate.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE)
    }
}

#[cfg(target_os = "windows")]
mod win_wasapi {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::slice;
    use std::time::{Duration, Instant};

    use windows::core::GUID;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_INVALIDATED,
        AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_NOPERSIST, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
        WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
    };
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use super::*;

    const SPEAKER_FRONT_LEFT: u32 = 0x1;
    const SPEAKER_FRONT_RIGHT: u32 = 0x2;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_PCM: GUID =
        GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

    pub struct WasapiDeviceFactory;

    impl AudioDeviceFactory for WasapiDeviceFactory {
        fn open_device(
            &self,
            wanted_rate: u32,
            config: &AudioOutputConfig,
        ) -> Result<Box<dyn AudioDevice>> {
            let dev = WasapiDevice::open(wanted_rate, config)?;
            Ok(Box::new(dev))
        }
    }

    pub struct WasapiDevice {
        enumerator: IMMDeviceEnumerator,
        client: IAudioClient,
        render: IAudioRenderClient,
        event: HANDLE,
        endpoint_id: String,
        format: DeviceFormat,
        last_device_check: Instant,
        closed: bool,
    }

    // SAFETY: The audio output loop owns WasapiDevice on a single COM-MTA thread.
    unsafe impl Send for WasapiDevice {}

    impl WasapiDevice {
        pub fn open(wanted_rate: u32, config: &AudioOutputConfig) -> Result<Self> {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                if hr.is_err() {
                    return Err(AudioError::Device(format!("CoInitializeEx failed: {hr:?}")));
                }

                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .map_err(|e| AudioError::Device(format!("MMDeviceEnumerator: {e}")))?;

                let device = enumerator
                    .GetDefaultAudioEndpoint(eRender, eConsole)
                    .map_err(|e| AudioError::Device(format!("GetDefaultAudioEndpoint: {e}")))?;

                let id_pwstr = device
                    .GetId()
                    .map_err(|e| AudioError::Device(format!("IMMDevice::GetId: {e}")))?;
                let endpoint_id = id_pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id_pwstr.as_ptr() as *const c_void));

                let wanted = clamp_sample_rate(wanted_rate);

                let mut client: IAudioClient = device
                    .Activate(CLSCTX_ALL, None)
                    .map_err(|e| AudioError::Device(format!("IMMDevice::Activate: {e}")))?;

                let mix_ptr = client
                    .GetMixFormat()
                    .map_err(|e| AudioError::Device(format!("GetMixFormat: {e}")))?;
                let mix_rate = (*mix_ptr).nSamplesPerSec.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE);
                CoTaskMemFree(Some(mix_ptr as *const c_void));

                let mut chosen: Option<(DeviceFormat, WAVEFORMATEXTENSIBLE)> = None;

                if config.mode == WasapiMode::ExclusiveWithSharedFallback && wanted != mix_rate {
                    let candidates = [
                        (32u16, 32u16, DeviceSampleFormat::F32, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
                        (32u16, 24u16, DeviceSampleFormat::I24In32, KSDATAFORMAT_SUBTYPE_PCM),
                        (32u16, 32u16, DeviceSampleFormat::I32, KSDATAFORMAT_SUBTYPE_PCM),
                        (16u16, 16u16, DeviceSampleFormat::I16, KSDATAFORMAT_SUBTYPE_PCM),
                    ];
                    for (bits, valid_bits, sample_fmt, subformat) in candidates {
                        let wf = make_extensible(wanted, 2, bits, valid_bits, subformat);
                        if client.IsFormatSupported(
                            AUDCLNT_SHAREMODE_EXCLUSIVE,
                            &wf.Format as *const WAVEFORMATEX,
                            None,
                        ) == S_OK
                        {
                            if let Ok(buf_frames) = init_exclusive(&client, &wf, config.buffer_duration) {
                                let dev_fmt = DeviceFormat {
                                    sample_rate: wanted,
                                    channels: 2,
                                    bits_per_sample: bits,
                                    sample_format: sample_fmt,
                                    exclusive: true,
                                    buffer_frames: buf_frames,
                                    block_frames: (wanted / 100).max(64).min(buf_frames / 2).max(1),
                                };
                                chosen = Some((dev_fmt, wf));
                                break;
                            }
                            // Re-activate client after a failed Initialize attempt.
                            client = device
                                .Activate(CLSCTX_ALL, None)
                                .map_err(|e| AudioError::Device(format!("IMMDevice::Activate retry: {e}")))?;
                        }
                    }
                }

                let (mut dev_fmt, _wf) = if let Some(pair) = chosen {
                    pair
                } else {
                    // Shared mode at device mix_rate (or native if mix_rate == wanted),
                    // avoiding Windows' internal resampler by driving rubato Sinc when needed.
                    let wf = make_extensible(
                        mix_rate,
                        2,
                        32,
                        32,
                        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
                    );
                    let hns_duration = (config.buffer_duration.as_nanos() / 100) as i64;
                    let base_flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_NOPERSIST;
                    let init_res = client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        base_flags,
                        hns_duration,
                        0,
                        &wf.Format as *const WAVEFORMATEX,
                        None,
                    );
                    if init_res.is_err() {
                        client = device
                            .Activate(CLSCTX_ALL, None)
                            .map_err(|e| AudioError::Device(format!("IMMDevice::Activate shared retry: {e}")))?;
                        let fallback_flags = base_flags
                            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                        client
                            .Initialize(
                                AUDCLNT_SHAREMODE_SHARED,
                                fallback_flags,
                                hns_duration,
                                0,
                                &wf.Format as *const WAVEFORMATEX,
                                None,
                            )
                            .map_err(|e| AudioError::Device(format!("IAudioClient::Initialize(shared): {e}")))?;
                    }
                    let buf_frames = client
                        .GetBufferSize()
                        .map_err(|e| AudioError::Device(format!("GetBufferSize: {e}")))?;
                    (
                        DeviceFormat {
                            sample_rate: mix_rate,
                            channels: 2,
                            bits_per_sample: 32,
                            sample_format: DeviceSampleFormat::F32,
                            exclusive: false,
                            buffer_frames: buf_frames,
                            block_frames: (mix_rate / 100).max(64).min(buf_frames / 2).max(1),
                        },
                        wf,
                    )
                };

                if dev_fmt.block_frames == 0 {
                    dev_fmt.block_frames = (dev_fmt.sample_rate / 100).max(2);
                }

                let render: IAudioRenderClient = client
                    .GetService()
                    .map_err(|e| AudioError::Device(format!("GetService(IAudioRenderClient): {e}")))?;

                let event = CreateEventW(None, false, false, None)
                    .map_err(|e| AudioError::Device(format!("CreateEventW: {e}")))?;

                if let Err(e) = client.SetEventHandle(event) {
                    let _ = CloseHandle(event);
                    return Err(AudioError::Device(format!("SetEventHandle: {e}")));
                }

                if let Err(e) = client.Start() {
                    let _ = CloseHandle(event);
                    return Err(AudioError::Device(format!("IAudioClient::Start: {e}")));
                }

                Ok(Self {
                    enumerator,
                    client,
                    render,
                    event,
                    endpoint_id,
                    format: dev_fmt,
                    last_device_check: Instant::now(),
                    closed: false,
                })
            }
        }

        fn check_default_endpoint_changed(&mut self) -> bool {
            if self.last_device_check.elapsed() < Duration::from_millis(500) {
                return false;
            }
            self.last_device_check = Instant::now();
            unsafe {
                let Ok(dev) = self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                    return true;
                };
                let Ok(id_pwstr) = dev.GetId() else {
                    return true;
                };
                let current_id = id_pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id_pwstr.as_ptr() as *const c_void));
                current_id != self.endpoint_id
            }
        }
    }

    unsafe fn init_exclusive(
        client: &IAudioClient,
        wf: &WAVEFORMATEXTENSIBLE,
        target_dur: Duration,
    ) -> std::result::Result<u32, windows::core::Error> {
        let mut default_period = 0i64;
        let mut min_period = 0i64;
        client.GetDevicePeriod(Some(&mut default_period), Some(&mut min_period))?;
        let requested = ((target_dur.as_nanos() / 100) as i64).max(min_period).max(default_period);

        match client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            requested,
            requested,
            &wf.Format as *const WAVEFORMATEX,
            None,
        ) {
            Ok(()) => client.GetBufferSize(),
            Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                let aligned_frames = client.GetBufferSize()?;
                let aligned_hns =
                    ((aligned_frames as i64) * 10_000_000) / (wf.Format.nSamplesPerSec as i64);
                client.Initialize(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    aligned_hns,
                    aligned_hns,
                    &wf.Format as *const WAVEFORMATEX,
                    None,
                )?;
                client.GetBufferSize()
            }
            Err(e) => Err(e),
        }
    }

    fn make_extensible(
        rate: u32,
        channels: u16,
        bits_per_sample: u16,
        valid_bits: u16,
        subformat: windows::core::GUID,
    ) -> WAVEFORMATEXTENSIBLE {
        let block_align = channels * (bits_per_sample / 8);
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: channels,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * (block_align as u32),
                nBlockAlign: block_align,
                wBitsPerSample: bits_per_sample,
                cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: valid_bits,
            },
            dwChannelMask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
            SubFormat: subformat,
        }
    }

    impl AudioDevice for WasapiDevice {
        fn format(&self) -> DeviceFormat {
            self.format
        }

        fn current_padding_frames(&self) -> u32 {
            if self.closed || self.format.exclusive {
                return 0;
            }
            unsafe { self.client.GetCurrentPadding().unwrap_or(0) }
        }

        fn write_frames_with(
            &mut self,
            scratch_f32: &mut [f32],
            fill_f32: &mut dyn FnMut(&mut [f32]) -> usize,
        ) -> Result<DeviceWriteStatus> {
            if self.closed {
                return Ok(DeviceWriteStatus::DeviceLost);
            }

            let deadline = Instant::now() + Duration::from_secs(1);

            let frames_to_write = loop {
                let padding = if self.format.exclusive {
                    0
                } else {
                    match unsafe { self.client.GetCurrentPadding() } {
                        Ok(p) => p,
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                            return Ok(DeviceWriteStatus::DeviceLost);
                        }
                        Err(e) => {
                            return Err(AudioError::Device(format!("GetCurrentPadding: {e}")));
                        }
                    }
                };
                let avail = self.format.buffer_frames.saturating_sub(padding);
                if avail >= self.format.block_frames || self.format.exclusive {
                    let candidate = if self.format.exclusive {
                        self.format.buffer_frames
                    } else {
                        avail.min((scratch_f32.len() / 2) as u32)
                    };
                    if candidate > 0 {
                        break candidate;
                    }
                }
                if Instant::now() >= deadline {
                    return Err(AudioError::Device("WASAPI audio client unresponsive".into()));
                }
                let wait = unsafe { WaitForSingleObject(self.event, 100) };
                if wait != WAIT_OBJECT_0 && Instant::now() >= deadline {
                    return Err(AudioError::Device("WASAPI event wait timeout".into()));
                }
            };

            let max_frames = (scratch_f32.len() / 2).min(frames_to_write as usize);
            if max_frames == 0 {
                return Ok(DeviceWriteStatus::Ok);
            }
            let rendered_frames = fill_f32(&mut scratch_f32[..max_frames * 2]);
            let write_frames = rendered_frames.min(max_frames);
            if write_frames == 0 {
                return Ok(DeviceWriteStatus::Ok);
            }

            unsafe {
                let ptr = match self.render.GetBuffer(write_frames as u32) {
                    Ok(p) => p,
                    Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                        return Ok(DeviceWriteStatus::DeviceLost);
                    }
                    Err(e) => return Err(AudioError::Device(format!("GetBuffer: {e}"))),
                };

                let total_samples = write_frames * 2;
                let src = &scratch_f32[..total_samples];
                match self.format.sample_format {
                    DeviceSampleFormat::F32 => {
                        let dst = slice::from_raw_parts_mut(ptr as *mut f32, total_samples);
                        dst.copy_from_slice(src);
                    }
                    DeviceSampleFormat::I32 => {
                        let dst = slice::from_raw_parts_mut(ptr as *mut i32, total_samples);
                        for (d, &s) in dst.iter_mut().zip(src.iter()) {
                            let v = (s.clamp(-1.0, 1.0) * (i32::MAX as f32)) as i32;
                            *d = v;
                        }
                    }
                    DeviceSampleFormat::I24In32 => {
                        let dst = slice::from_raw_parts_mut(ptr as *mut i32, total_samples);
                        for (d, &s) in dst.iter_mut().zip(src.iter()) {
                            let v = (s.clamp(-1.0, 1.0) * 8_388_607.0) as i32;
                            *d = v << 8;
                        }
                    }
                    DeviceSampleFormat::I16 => {
                        let dst = slice::from_raw_parts_mut(ptr as *mut i16, total_samples);
                        for (d, &s) in dst.iter_mut().zip(src.iter()) {
                            let v = (s.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16;
                            *d = v;
                        }
                    }
                }

                if let Err(e) = self.render.ReleaseBuffer(write_frames as u32, 0) {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        return Ok(DeviceWriteStatus::DeviceLost);
                    }
                    return Err(AudioError::Device(format!("ReleaseBuffer: {e}")));
                }
            }

            if self.check_default_endpoint_changed() {
                return Ok(DeviceWriteStatus::DefaultDeviceChanged);
            }
            Ok(DeviceWriteStatus::Ok)
        }

        fn drain(&mut self, timeout: Duration) -> Result<()> {
            if self.closed || self.format.exclusive {
                return Ok(());
            }
            let deadline = Instant::now() + timeout;
            loop {
                let padding = unsafe { self.client.GetCurrentPadding().unwrap_or(0) };
                if padding == 0 || Instant::now() >= deadline {
                    return Ok(());
                }
                unsafe {
                    WaitForSingleObject(self.event, 50);
                }
            }
        }

        fn close(&mut self) {
            if !self.closed {
                self.closed = true;
                unsafe {
                    let _ = self.client.Stop();
                    if !self.event.is_invalid() {
                        let _ = CloseHandle(self.event);
                        self.event = HANDLE::default();
                    }
                }
            }
        }
    }

    impl Drop for WasapiDevice {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(target_os = "windows")]
pub use win_wasapi::{WasapiDevice, WasapiDeviceFactory};

#[cfg(not(target_os = "windows"))]
pub struct WasapiDeviceFactory;

#[cfg(not(target_os = "windows"))]
impl AudioDeviceFactory for WasapiDeviceFactory {
    fn open_device(
        &self,
        _wanted_rate: u32,
        _config: &AudioOutputConfig,
    ) -> Result<Box<dyn AudioDevice>> {
        Err(AudioError::Device("WASAPI is only available on Windows".into()))
    }
}
