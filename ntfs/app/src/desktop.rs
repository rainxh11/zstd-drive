//! A DirectComposition swap chain on each HWND keeps egui's premultiplied
//! alpha intact all the way to DWM. No screen capture or desktop sampling.
use crate::gui::{self, Dashboard};
use anyhow::{Context as _, Result};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::windows::WindowAttributesExtWindows,
    window::{Icon, Window, WindowId, WindowLevel},
};

pub fn image(bytes: &[u8], width: u32) -> Result<egui::ColorImage> {
    let pixels = image::load_from_memory(bytes)?
        .resize(width, width, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [pixels.width() as usize, pixels.height() as usize],
        &pixels,
    ))
}

struct Device {
    d3d: ID3D11Device,
    immediate: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    composition: IDCompositionDevice,
}
impl Device {
    fn new() -> Result<Self> {
        let mut device = None;
        let mut context = None;
        // Software rendering keeps the dashboard available on VM adapters.
        for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let result = unsafe {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            };
            if result.is_ok() {
                break;
            }
            if kind == D3D_DRIVER_TYPE_WARP {
                result?
            }
        }
        let d3d = device.context("No Direct3D device")?;
        let dxgi: IDXGIDevice = d3d.cast()?;
        Ok(Self {
            factory: unsafe { dxgi.GetAdapter()?.GetParent()? },
            composition: unsafe { DCompositionCreateDevice(&dxgi)? },
            d3d,
            immediate: context.context("No D3D immediate context")?,
        })
    }
}

pub struct View {
    pub hwnd: windows_sys::Win32::Foundation::HWND,
    pub ctx: egui::Context,
    input: egui_winit::State,
    renderer: egui_directx11::Renderer,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    chain: IDXGISwapChain1,
    size: PhysicalSize<u32>,
    window: Window,
}
impl View {
    fn new(events: &ActiveEventLoop, gpu: &Device, popup: bool) -> Result<Self> {
        let attrs = Window::default_attributes()
            .with_visible(false)
            .with_transparent(true)
            .with_decorations(false)
            .with_no_redirection_bitmap(true)
            .with_resizable(!popup);
        let attrs = if popup {
            attrs
                .with_title("ZstdDrive menu")
                .with_skip_taskbar(true)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_inner_size(LogicalSize::new(316., 388.))
        } else {
            let icon = image::load_from_memory(include_bytes!(
                "../../../ui-design-system/tray/ZstdDrive-tray.png"
            ))?
            .into_rgba8();
            let (w, h) = icon.dimensions();
            attrs
                .with_title("ZstdDrive")
                .with_window_icon(Some(Icon::from_rgba(icon.into_raw(), w, h)?))
                .with_inner_size(LogicalSize::new(800., 735.))
                .with_min_inner_size(LogicalSize::new(600., 500.))
        };
        let window = events.create_window(attrs)?;
        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("Expected a Windows handle")
        };
        let hwnd = handle.hwnd.get() as _;
        let size = window.inner_size();
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.width.max(1),
            Height: size.height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        // SAFETY: targets and visuals are released before their window.
        let (chain, target, visual) = unsafe {
            let chain = gpu
                .factory
                .CreateSwapChainForComposition(&gpu.d3d, &desc, None)?;
            let target = gpu.composition.CreateTargetForHwnd(HWND(hwnd), false)?;
            let visual = gpu.composition.CreateVisual()?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            gpu.composition.Commit()?;
            (chain, target, visual)
        };
        let ctx = egui::Context::default();
        gui::style(&ctx);
        let input = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        Ok(Self {
            hwnd,
            ctx,
            input,
            window,
            chain,
            size,
            _target: target,
            _visual: visual,
            renderer: egui_directx11::Renderer::new(&gpu.d3d)?,
        })
    }
    fn paint(&mut self, gpu: &Device, draw: impl FnMut(&egui::Context)) -> Result<Duration> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(Duration::from_millis(250));
        }
        let mut input = self.input.take_egui_input(&self.window);
        egui_winit::update_viewport_info(
            input.viewports.entry(egui::ViewportId::ROOT).or_default(),
            &self.ctx,
            &self.window,
            false,
        );
        let (paint, platform, viewports) = egui_directx11::split_output(self.ctx.run(input, draw));
        self.input.handle_platform_output(&self.window, platform);
        let delay = viewports
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |v| v.repaint_delay);
        // SAFETY: the immediate context and presentation run on this thread.
        // Unbind the previous back buffer before resizing either window.
        unsafe {
            if self.size != size {
                gpu.immediate.OMSetRenderTargets(None, None);
                self.chain.ResizeBuffers(
                    2,
                    size.width,
                    size.height,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                self.size = size;
            }
            let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut target = None;
            gpu.d3d
                .CreateRenderTargetView(&buffer, None, Some(&mut target))?;
            let target = target.context("No render target")?;
            gpu.immediate.ClearRenderTargetView(&target, &[0.; 4]);
            self.renderer
                .render(&gpu.immediate, &target, &self.ctx, paint)?;
            self.chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(delay)
    }
}

struct Desktop {
    app: Dashboard,
    root: View,
    popup: View,
    gpu: Device,
    dirty: bool,
    deadline: Instant,
}
impl Desktop {
    fn draw(&mut self) -> Result<()> {
        self.app.tick();
        let main = self.root.window.is_visible() != Some(false)
            && self.root.window.is_minimized() != Some(true);
        let mut delay = if main {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        };
        if main {
            delay = delay.min(self.root.paint(&self.gpu, |ctx| self.app.draw(ctx))?);
        }
        if let Some(tray) = &self.app.tray
            && tray.menu_open()
        {
            let tint = self.app.tint();
            tray.place(self.popup.hwnd, tint);
            delay = delay
                .min(Duration::from_millis(250))
                .min(self.popup.paint(&self.gpu, |ctx| tray.draw_menu(ctx))?);
        }
        self.deadline = Instant::now() + delay.max(Duration::from_millis(8));
        self.dirty = false;
        Ok(())
    }
}
type Create = Box<dyn FnOnce(&View, &View) -> Result<Dashboard>>;
struct Runner {
    create: Option<Create>,
    desktop: Option<Desktop>,
    error: Option<anyhow::Error>,
}
impl Runner {
    fn start(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let Some(create) = self.create.take() else {
            return Ok(());
        };
        let gpu = Device::new()?;
        let mut root = View::new(events, &gpu, false)?;
        let popup = View::new(events, &gpu, true)?;
        let mut app = create(&root, &popup)?;
        app.tick();
        root.paint(&gpu, |ctx| app.draw(ctx))?;
        root.window.set_visible(true);
        self.desktop = Some(Desktop {
            app,
            root,
            popup,
            gpu,
            dirty: true,
            deadline: Instant::now(),
        });
        Ok(())
    }
}
impl ApplicationHandler for Runner {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if let Err(e) = self.start(events) {
            self.error = Some(e);
            events.exit()
        }
    }
    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(d) = self.desktop.as_mut() else {
            return;
        };
        let menu = id == d.popup.window.id();
        let view = if menu {
            &mut d.popup
        } else if id == d.root.window.id() {
            &mut d.root
        } else {
            return;
        };
        let result = view.input.on_window_event(&view.window, &event);
        match event {
            WindowEvent::CloseRequested if !menu => events.exit(),
            WindowEvent::CloseRequested | WindowEvent::Focused(false) if menu => {
                if let Some(tray) = &d.app.tray {
                    tray.dismiss();
                }
            }
            _ => {}
        }
        d.dirty |= result.repaint
            || matches!(
                event,
                WindowEvent::RedrawRequested | WindowEvent::Resized(_)
            );
    }
    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if let Some(d) = self.desktop.as_mut() {
            if (d.dirty || Instant::now() >= d.deadline)
                && let Err(e) = d.draw()
            {
                self.error = Some(e);
                events.exit();
                return;
            }
            events.set_control_flow(ControlFlow::WaitUntil(d.deadline));
        }
    }
}
pub fn run(create: Create) -> Result<()> {
    let mut runner = Runner {
        create: Some(create),
        desktop: None,
        error: None,
    };
    EventLoop::new()?.run_app(&mut runner)?;
    runner.error.map_or(Ok(()), Err)
}
