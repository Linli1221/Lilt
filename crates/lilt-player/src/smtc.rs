//! Windows System Media Transport Controls (SMTC) integration.
//!
//! All WinRT SMTC calls run on a dedicated multithreaded-apartment worker
//! thread so callers (playback engine, audio/UI threads) never block on COM/WinRT
//! thumbnail stream creation or timeline updates.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use lilt_core::MediaCommand;
use parking_lot::Mutex;

/// Playback status reported to the OS media overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcPlaybackState {
    /// No active playback or player stopped.
    Stopped,
    /// Playback paused.
    Paused,
    /// Playback active.
    Playing,
}

/// Track metadata shown in the OS media overlay.
#[derive(Debug, Clone)]
pub struct SmtcMetadata {
    /// Track title.
    pub title: String,
    /// Track artist string.
    pub artist: String,
    /// Album title.
    pub album: String,
    /// Optional encoded album art image bytes (JPEG/PNG).
    pub cover_bytes: Option<Vec<u8>>,
}

#[derive(Debug)]
enum SmtcCommand {
    AttachWindow(isize),
    SetMetadata(SmtcMetadata),
    SetPlaybackState(SmtcPlaybackState),
    SetTimeline { position_ms: u64, duration_ms: u64 },
    Clear,
    Shutdown,
}

/// Cross-platform handle to the OS media controls bridge (WinRT SMTC on Windows).
pub struct SmtcController {
    tx: Mutex<Option<mpsc::Sender<SmtcCommand>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SmtcController {
    /// Creates a new SMTC controller dispatching media key & seek events to `on_command`.
    pub fn new(on_command: Arc<dyn Fn(MediaCommand) + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("lilt-smtc".into())
            .spawn(move || {
                #[cfg(target_os = "windows")]
                win::run_worker(rx, on_command);
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = on_command;
                    while let Ok(cmd) = rx.recv() {
                        if matches!(cmd, SmtcCommand::Shutdown) {
                            break;
                        }
                    }
                }
            })
            .ok();

        Self {
            tx: Mutex::new(handle.as_ref().map(|_| tx)),
            worker: Mutex::new(handle),
        }
    }

    /// Binds SMTC to the application top-level window handle (`HWND` as `isize`).
    pub fn attach_window(&self, hwnd: isize) {
        self.send(SmtcCommand::AttachWindow(hwnd));
    }

    /// Updates displayed track title, artist, album, and optional artwork bytes.
    pub fn set_metadata(&self, metadata: SmtcMetadata) {
        self.send(SmtcCommand::SetMetadata(metadata));
    }

    /// Updates the SMTC playback state (`Playing`, `Paused`, `Stopped`).
    pub fn set_playback_state(&self, state: SmtcPlaybackState) {
        self.send(SmtcCommand::SetPlaybackState(state));
    }

    /// Updates the SMTC timeline position and duration in milliseconds.
    pub fn set_timeline(&self, position_ms: u64, duration_ms: u64) {
        self.send(SmtcCommand::SetTimeline {
            position_ms,
            duration_ms,
        });
    }

    /// Clears active metadata and sets playback status to stopped.
    pub fn clear(&self) {
        self.send(SmtcCommand::Clear);
    }

    /// Cleanly tears down SMTC subscriptions and joins the worker thread.
    pub fn shutdown(&self) {
        if let Some(tx) = self.tx.lock().take() {
            let _ = tx.send(SmtcCommand::Shutdown);
        }
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }

    fn send(&self, cmd: SmtcCommand) {
        if let Some(tx) = self.tx.lock().as_ref() {
            let _ = tx.send(cmd);
        }
    }
}

impl Drop for SmtcController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::sync::{Arc, mpsc};

    use lilt_core::MediaCommand;
    use tracing::debug;
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
        SystemMediaTransportControls, SystemMediaTransportControlsButton,
        SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::{
        DataWriter, IRandomAccessStream, InMemoryRandomAccessStream, RandomAccessStreamReference,
    };
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE};
    use windows::Win32::System::WinRT::{
        ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
    };
    use windows::core::{HSTRING, Interface, factory};

    use super::{SmtcCommand, SmtcMetadata, SmtcPlaybackState};

    struct AttachedSmtc {
        controls: SystemMediaTransportControls,
        button_token: i64,
        seek_token: i64,
        thumb_stream: Option<InMemoryRandomAccessStream>,
    }

    impl AttachedSmtc {
        fn detach(&mut self) {
            let _ = self.controls.RemoveButtonPressed(self.button_token);
            let _ = self
                .controls
                .RemovePlaybackPositionChangeRequested(self.seek_token);
            if let Ok(updater) = self.controls.DisplayUpdater() {
                let _ = updater.ClearAll();
                let _ = updater.Update();
            }
            let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            let _ = self.controls.SetIsEnabled(false);
            if let Some(stream) = self.thumb_stream.take() {
                let _ = stream.Close();
            }
        }
    }

    struct WorkerState {
        attached: Option<AttachedSmtc>,
        pending_meta: Option<SmtcMetadata>,
        pending_state: SmtcPlaybackState,
        pending_timeline: Option<(u64, u64)>,
        on_command: Arc<dyn Fn(MediaCommand) + Send + Sync>,
    }

    pub(super) fn run_worker(
        rx: mpsc::Receiver<SmtcCommand>,
        on_command: Arc<dyn Fn(MediaCommand) + Send + Sync>,
    ) {
        let initialized = match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => true,
            Err(err) if err.code() == RPC_E_CHANGED_MODE || err.code() == S_FALSE => false,
            Err(err) => {
                debug!("RoInitialize failed for SMTC worker: {err}");
                false
            }
        };

        let mut state = WorkerState {
            attached: None,
            pending_meta: None,
            pending_state: SmtcPlaybackState::Stopped,
            pending_timeline: None,
            on_command,
        };

        while let Ok(cmd) = rx.recv() {
            match cmd {
                SmtcCommand::AttachWindow(hwnd) => attach(&mut state, hwnd),
                SmtcCommand::SetMetadata(meta) => {
                    apply_metadata(&mut state.attached, &meta);
                    state.pending_meta = Some(meta);
                }
                SmtcCommand::SetPlaybackState(pb) => {
                    state.pending_state = pb;
                    apply_playback_state(&state.attached, pb);
                }
                SmtcCommand::SetTimeline {
                    position_ms,
                    duration_ms,
                } => {
                    state.pending_timeline = Some((position_ms, duration_ms));
                    apply_timeline(&state.attached, position_ms, duration_ms);
                }
                SmtcCommand::Clear => {
                    state.pending_meta = None;
                    state.pending_state = SmtcPlaybackState::Stopped;
                    state.pending_timeline = None;
                    if let Some(attached) = state.attached.as_mut() {
                        if let Ok(updater) = attached.controls.DisplayUpdater() {
                            let _ = updater.ClearAll();
                            let _ = updater.Update();
                        }
                        let _ = attached
                            .controls
                            .SetPlaybackStatus(MediaPlaybackStatus::Stopped);
                        if let Some(stream) = attached.thumb_stream.take() {
                            let _ = stream.Close();
                        }
                    }
                }
                SmtcCommand::Shutdown => break,
            }
        }

        if let Some(mut attached) = state.attached.take() {
            attached.detach();
        }
        if initialized {
            unsafe { RoUninitialize() };
        }
    }

    fn attach(state: &mut WorkerState, hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        if let Some(mut old) = state.attached.take() {
            old.detach();
        }

        let interop = match factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
        {
            Ok(interop) => interop,
            Err(err) => {
                debug!("SMTC interop factory unavailable: {err}");
                return;
            }
        };

        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let controls: SystemMediaTransportControls = unsafe {
            match interop.GetForWindow(hwnd) {
                Ok(c) => c,
                Err(err) => {
                    debug!("SMTC GetForWindow failed: {err}");
                    return;
                }
            }
        };

        let _ = controls.SetIsEnabled(true);
        let _ = controls.SetIsPlayEnabled(true);
        let _ = controls.SetIsPauseEnabled(true);
        let _ = controls.SetIsNextEnabled(true);
        let _ = controls.SetIsPreviousEnabled(true);
        let _ = controls.SetIsStopEnabled(false);

        let cmd_cb = Arc::clone(&state.on_command);
        let btn_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_sender, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            if let Ok(button) = args.Button() {
                match button {
                    SystemMediaTransportControlsButton::Play => cmd_cb(MediaCommand::Play),
                    SystemMediaTransportControlsButton::Pause => cmd_cb(MediaCommand::Pause),
                    SystemMediaTransportControlsButton::Stop => cmd_cb(MediaCommand::Pause),
                    SystemMediaTransportControlsButton::Next => cmd_cb(MediaCommand::Next),
                    SystemMediaTransportControlsButton::Previous => cmd_cb(MediaCommand::Previous),
                    _ => {}
                }
            }
            Ok(())
        });

        let button_token = controls.ButtonPressed(&btn_handler).unwrap_or(0);

        let seek_cb = Arc::clone(&state.on_command);
        let seek_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            PlaybackPositionChangeRequestedEventArgs,
        >::new(move |_sender, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            if let Ok(ts) = args.RequestedPlaybackPosition() {
                let ms = (ts.Duration.max(0) / 10_000) as u64;
                seek_cb(MediaCommand::SeekMs(ms));
            }
            Ok(())
        });

        let seek_token = controls
            .PlaybackPositionChangeRequested(&seek_handler)
            .unwrap_or(0);

        state.attached = Some(AttachedSmtc {
            controls,
            button_token,
            seek_token,
            thumb_stream: None,
        });

        if let Some(meta) = state.pending_meta.clone() {
            apply_metadata(&mut state.attached, &meta);
        }
        apply_playback_state(&state.attached, state.pending_state);
        if let Some((pos, dur)) = state.pending_timeline {
            apply_timeline(&state.attached, pos, dur);
        }
    }

    fn apply_playback_state(attached: &Option<AttachedSmtc>, pb: SmtcPlaybackState) {
        let Some(attached) = attached.as_ref() else {
            return;
        };
        let status = match pb {
            SmtcPlaybackState::Stopped => MediaPlaybackStatus::Stopped,
            SmtcPlaybackState::Paused => MediaPlaybackStatus::Paused,
            SmtcPlaybackState::Playing => MediaPlaybackStatus::Playing,
        };
        let _ = attached.controls.SetPlaybackStatus(status);
    }

    fn apply_metadata(attached: &mut Option<AttachedSmtc>, meta: &SmtcMetadata) {
        let Some(attached) = attached.as_mut() else {
            return;
        };
        let Ok(updater) = attached.controls.DisplayUpdater() else {
            return;
        };
        let _ = updater.SetType(MediaPlaybackType::Music);
        if let Ok(music) = updater.MusicProperties() {
            let _ = music.SetTitle(&HSTRING::from(meta.title.as_str()));
            let _ = music.SetArtist(&HSTRING::from(meta.artist.as_str()));
            let _ = music.SetAlbumTitle(&HSTRING::from(meta.album.as_str()));
        }

        if let Some(old_stream) = attached.thumb_stream.take() {
            let _ = old_stream.Close();
        }
        if let Some(bytes) = meta.cover_bytes.as_deref() {
            if !bytes.is_empty() {
                if let Some((stream, reference)) = create_thumbnail_stream(bytes) {
                    let _ = updater.SetThumbnail(&reference);
                    attached.thumb_stream = Some(stream);
                }
            }
        }
        let _ = updater.Update();
    }

    fn create_thumbnail_stream(
        bytes: &[u8],
    ) -> Option<(InMemoryRandomAccessStream, RandomAccessStreamReference)> {
        let stream = InMemoryRandomAccessStream::new().ok()?;
        let output = stream.GetOutputStreamAt(0).ok()?;
        let writer = DataWriter::CreateDataWriter(&output).ok()?;
        writer.WriteBytes(bytes).ok()?;
        let _ = writer.StoreAsync().ok()?.join().ok()?;
        let _ = writer.FlushAsync().ok()?.join().ok()?;
        let _ = writer.DetachStream();
        let _ = writer.Close();
        stream.Seek(0).ok()?;
        let ras: IRandomAccessStream = stream.cast().ok()?;
        let reference = RandomAccessStreamReference::CreateFromStream(&ras).ok()?;
        Some((stream, reference))
    }

    fn apply_timeline(attached: &Option<AttachedSmtc>, position_ms: u64, duration_ms: u64) {
        let Some(attached) = attached.as_ref() else {
            return;
        };
        if duration_ms == 0 {
            return;
        }
        let Ok(props) = SystemMediaTransportControlsTimelineProperties::new() else {
            return;
        };
        let dur_ticks = duration_ms.saturating_mul(10_000).min(i64::MAX as u64) as i64;
        let pos_ticks = position_ms
            .min(duration_ms)
            .saturating_mul(10_000)
            .min(i64::MAX as u64) as i64;
        let zero = TimeSpan { Duration: 0 };
        let _ = props.SetStartTime(zero);
        let _ = props.SetMinSeekTime(zero);
        let _ = props.SetEndTime(TimeSpan {
            Duration: dur_ticks,
        });
        let _ = props.SetMaxSeekTime(TimeSpan {
            Duration: dur_ticks,
        });
        let _ = props.SetPosition(TimeSpan {
            Duration: pos_ticks,
        });
        let _ = attached.controls.UpdateTimelineProperties(&props);
    }
}
