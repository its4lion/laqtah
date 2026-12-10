//! Windows.Graphics.Capture video path.
//!
//! The thread owns the apartment-bound WinRT and D3D11 objects. It reports the item size before
//! FFmpeg is spawned, then receives FFmpeg stdin and starts the capture session. Frames are
//! copied to a staging texture, scaled to the requested output size and written as packed BGRA
//! at the requested constant frame rate. A late frame duplicates the previous one; a frame that
//! arrives early is dropped.

use super::Shared;
use super::picker::Target;
use anyhow::{Context, Result, anyhow, bail};
use std::ffi::c_void;
use std::io::Write;
use std::process::ChildStdin;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoGetActivationFactory, RoInitialize};
use windows::core::{HSTRING, IInspectable, Interface};

/// Arguments for one WGC capture thread.
pub(super) struct Args {
    pub(super) target: Target,
    pub(super) output_width: u32,
    pub(super) output_height: u32,
    pub(super) fps: u32,
    pub(super) shared: Arc<Shared>,
    pub(super) ready: SyncSender<Result<(u32, u32), String>>,
    pub(super) stdin: Receiver<ChildStdin>,
    pub(super) started: SyncSender<Result<(), String>>,
}

/// Starts the capture thread. The thread reports readiness after creating the WGC item but
/// before starting the session, so the worker can sequence FFmpeg correctly.
pub(super) fn spawn(args: Args) -> Result<std::thread::JoinHandle<()>> {
    let guarded = args.shared.clone();
    let label = args.target.label().to_string();
    std::thread::Builder::new()
        .name("laqtah-wgc-video".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(args)));
            if result.is_err() {
                guarded.fail(label);
            }
        })
        .context("Could not start the WGC capture thread")
}

fn run(args: Args) {
    let result = run_inner(&args);
    if let Err(error) = result {
        let label = args.target.label().to_string();
        let _ = args.ready.send(Err(error.to_string()));
        let _ = args.started.send(Err(error.to_string()));
        if !args.shared.stop_requested() {
            args.shared.fail(label);
        }
    }
}

fn run_inner(args: &Args) -> Result<()> {
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        bail!("Windows.Graphics.Capture is not supported on this Windows build");
    }
    let item = create_item(&args.target)?;
    let item_size = item.Size().context("The capture item has no size")?;
    if item_size.Width <= 0 || item_size.Height <= 0 {
        bail!("The selected window or display has no drawable surface");
    }

    let (device, context, winrt_device) = create_device()?;
    let size = SizeInt32 { Width: item_size.Width, Height: item_size.Height };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        3,
        size,
    )
    .context("Could not create the Direct3D11 capture frame pool")?;
    let session =
        pool.CreateCaptureSession(&item).context("Could not create the WGC capture session")?;
    let _ = session.SetIsCursorCaptureEnabled(true);
    let _ = session.SetIsBorderRequired(false);

    let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
    let frame_handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
        move |_sender, _args| {
            let _ = wake_tx.try_send(());
            Ok(())
        },
    );
    let frame_token =
        pool.FrameArrived(&frame_handler).context("Could not subscribe to WGC frames")?;

    let closed_label = args.target.label().to_string();
    let closed_shared = args.shared.clone();
    let closed_handler =
        TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_sender, _args| {
            closed_shared.fail(closed_label.clone());
            Ok(())
        });
    let _closed_token =
        item.Closed(&closed_handler).context("Could not subscribe to capture item closure")?;

    let _ = args.ready.send(Ok((item_size.Width as u32, item_size.Height as u32)));

    let mut stdin = match args.stdin.recv_timeout(Duration::from_secs(30)) {
        Ok(stdin) => stdin,
        Err(_) => bail!("The encoder did not connect before the capture start timed out"),
    };

    let mut state = State {
        device,
        context,
        winrt_device,
        pool,
        session,
        staging: None,
        pending_size: None,
        width: item_size.Width as u32,
        height: item_size.Height as u32,
        output_width: args.output_width.max(2),
        output_height: args.output_height.max(2),
        frame_token,
    };
    if let Err(error) = state.start() {
        let _ = args.started.send(Err(error.to_string()));
        return Err(error);
    }
    let _ = args.started.send(Ok(()));

    let fps = args.fps.max(1);
    let interval = Duration::from_secs_f64(1.0 / fps as f64);
    let mut next_due = Instant::now();
    let mut last_frame: Option<Vec<u8>> = None;
    while !args.shared.stop_requested() {
        let timeout = next_due.saturating_duration_since(Instant::now());
        let _ = wake_rx.recv_timeout(timeout);
        while wake_rx.try_recv().is_ok() {}
        if let Some(frame) = state.latest()? {
            last_frame = Some(frame);
        }
        let now = Instant::now();
        if now >= next_due {
            if let Some(frame) = &last_frame
                && let Err(error) = stdin.write_all(frame)
            {
                if !args.shared.stop_requested() {
                    args.shared.fail("The video encoder pipe closed");
                    return Err(anyhow!("The FFmpeg video pipe closed: {error}"));
                }
                break;
            }
            next_due += interval;
            if next_due <= now {
                next_due = now + interval;
            }
        }
    }
    let _ = state.stop();
    drop(stdin);
    Ok(())
}

struct State {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    pending_size: Option<SizeInt32>,
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
    frame_token: i64,
}

impl State {
    fn start(&mut self) -> Result<()> {
        self.session.StartCapture().context("WGC refused to start the capture session")
    }

    fn stop(&mut self) -> Result<()> {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
        Ok(())
    }

    fn latest(&mut self) -> Result<Option<Vec<u8>>> {
        let mut latest = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            latest = Some(self.copy_frame(&frame)?);
            let _ = frame.Close();
            self.apply_pending_resize()?;
        }
        Ok(latest)
    }

    fn apply_pending_resize(&mut self) -> Result<()> {
        let Some(size) = self.pending_size.take() else {
            return Ok(());
        };
        self.pool
            .Recreate(&self.winrt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)
            .context("Could not resize the WGC frame pool")?;
        self.width = size.Width.max(1) as u32;
        self.height = size.Height.max(1) as u32;
        self.staging = None;
        Ok(())
    }

    fn copy_frame(&mut self, frame: &Direct3D11CaptureFrame) -> Result<Vec<u8>> {
        let content = frame.ContentSize().context("WGC did not report frame size")?;
        let width = content.Width.max(1) as u32;
        let height = content.Height.max(1) as u32;
        if width != self.width || height != self.height {
            self.pending_size = Some(SizeInt32 { Width: content.Width, Height: content.Height });
        }

        let surface: IDirect3DSurface = frame.Surface().context("WGC frame has no surface")?;
        let access: IDirect3DDxgiInterfaceAccess =
            surface.cast().context("WGC surface is not a DXGI surface")?;
        let texture: ID3D11Texture2D =
            unsafe { access.GetInterface() }.context("WGC surface is not a D3D11 texture")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Format != windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM {
            bail!(
                "The capture surface is {:?}; this build supports SDR BGRA monitor/window capture only",
                desc.Format
            );
        }

        if !matches!(self.staging, Some((w, h, _)) if w == desc.Width && h == desc.Height) {
            let mut staging_desc = desc;
            staging_desc.Usage = D3D11_USAGE_STAGING;
            staging_desc.BindFlags = 0;
            staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            staging_desc.MiscFlags = 0;
            staging_desc.MipLevels = 1;
            staging_desc.ArraySize = 1;
            staging_desc.SampleDesc.Count = 1;
            staging_desc.SampleDesc.Quality = 0;
            let mut staging = None;
            unsafe { self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
                .context("Could not create the WGC staging texture")?;
            self.staging = Some((desc.Width, desc.Height, staging.context("No staging texture")?));
        }
        let staging = &self.staging.as_ref().expect("staging was just created").2;
        unsafe { self.context.CopyResource(staging, &texture) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .context("Could not map the WGC staging texture")?;
        let source = unsafe {
            std::slice::from_raw_parts(
                mapped.pData as *const u8,
                mapped.RowPitch as usize * desc.Height as usize,
            )
        };
        let scaled = scale_bgra(
            source,
            desc.Width,
            desc.Height,
            mapped.RowPitch as usize,
            self.output_width,
            self.output_height,
        );
        unsafe { self.context.Unmap(staging, 0) };
        Ok(scaled)
    }
}

fn create_item(target: &Target) -> Result<GraphicsCaptureItem> {
    let factory: IGraphicsCaptureItemInterop = unsafe {
        RoGetActivationFactory(&HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureItem"))
    }
    .context("WGC is unavailable on this Windows build")?;
    match target {
        Target::Window { hwnd, .. } => unsafe {
            factory
                .CreateForWindow(HWND(*hwnd as *mut c_void))
                .context("WGC refused the selected window; it may be protected or minimized")
        },
        Target::Monitor { hmonitor, .. } => unsafe {
            factory
                .CreateForMonitor(HMONITOR(*hmonitor as *mut c_void))
                .context("WGC refused the selected display")
        },
    }
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice)> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .context("Could not create a hardware D3D11 device for WGC")?;
    let device = device.context("D3D11 did not return a device")?;
    let context = context.context("D3D11 did not return an immediate context")?;
    let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice =
        device.cast().context("D3D11 device is not a DXGI device")?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .context("Could not create the WinRT D3D11 device")?;
    let winrt = inspectable.cast().context("Could not obtain IDirect3DDevice")?;
    Ok((device, context, winrt))
}

/// Nearest-neighbour BGRA scaling to a fixed encoder input size. The first version favors
/// correctness and a stable FFmpeg input over a GPU color pipeline; `plan/windows.md` records
/// the GPU conversion as the measured follow-up if this readback is too expensive.
fn scale_bgra(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    source_pitch: usize,
    output_width: u32,
    output_height: u32,
) -> Vec<u8> {
    let output_width = output_width.max(2);
    let output_height = output_height.max(2);
    let mut output = vec![0u8; output_width as usize * output_height as usize * 4];
    if source_width == 0 || source_height == 0 {
        return output;
    }
    for y in 0..output_height {
        let source_y = (u64::from(y) * u64::from(source_height) / u64::from(output_height))
            .min(u64::from(source_height - 1)) as usize;
        let source_row = &source[source_y * source_pitch..];
        let output_row = y as usize * output_width as usize * 4;
        for x in 0..output_width {
            let source_x = (u64::from(x) * u64::from(source_width) / u64::from(output_width))
                .min(u64::from(source_width - 1)) as usize;
            let source_offset = source_x * 4;
            let output_offset = output_row + x as usize * 4;
            if source_offset + 4 <= source_row.len() && output_offset + 4 <= output.len() {
                output[output_offset..output_offset + 4]
                    .copy_from_slice(&source_row[source_offset..source_offset + 4]);
            }
        }
    }
    output
}
