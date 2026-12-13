//! GPU drawing on the Windows visual layer (Windows.UI.Composition):
//!
//! ```text
//! root ─┬─ glass    SpriteVisual  · DWM host-backdrop (live frosted blur) · clip = notch path
//!       ├─ fill     ShapeVisual   · notch path filled with tint (black → smoked glass)
//!       └─ content  SpriteVisual  · Direct2D drawing surface             · clip = notch path
//! ```
//! Shape, glass and content all change inside one composition commit, so the
//! edge never tears from the content during an animation. Composition units are
//! physical pixels; Direct2D drawing is in DIPs (`SetDpi`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use windows::core::{implement, Interface, Ref, Result, BOOL, HSTRING, PCWSTR};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::{IGeometrySource2D, IGeometrySource2D_Impl};
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::Win32::Foundation::{E_NOTIMPL, HMODULE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Graphics::Direct2D::{IGeometrySource2DInterop, IGeometrySource2DInterop_Impl};
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT};
use windows_numerics::{Matrix3x2, Vector2, Vector2 as WVec2};

pub type Rgba = [f32; 4];

pub const fn hex(rgb: u32, a: f32) -> Rgba {
    [((rgb >> 16) & 255) as f32 / 255.0, ((rgb >> 8) & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0, a]
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align { Left, Center, Right }

pub const REGULAR: i32 = 400;
pub const MEDIUM: i32 = 500;
pub const SEMIBOLD: i32 = 600;
pub const BOLD: i32 = 700;

/// Decoded premultiplied-BGRA pixels plus a lazily created GPU bitmap.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
    bmp: RefCell<Option<ID2D1Bitmap1>>,
    /// The same picture at the pixel size it was last drawn at as an icon (`Gfx::app_icon`).
    fit: RefCell<Option<(u32, Box<Image>)>>,
}

impl Image {
    pub fn new(w: u32, h: u32, px: Vec<u8>) -> Self {
        Self { w, h, px, bmp: RefCell::new(None), fit: RefCell::new(None) }
    }
}

/// Hands a Direct2D geometry to the composition engine (CompositionPath).
#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct GeometrySource(ID2D1Geometry);

impl IGeometrySource2D_Impl for GeometrySource_Impl {}

impl IGeometrySource2DInterop_Impl for GeometrySource_Impl {
    fn GetGeometry(&self) -> Result<ID2D1Geometry> {
        Ok(self.0.clone())
    }
    fn TryGetGeometryUsingFactory(&self, _: Ref<ID2D1Factory>) -> Result<ID2D1Geometry> {
        Err(E_NOTIMPL.into())
    }
}

struct Scene {
    _queue: Option<DispatcherQueueController>,
    _compositor: Compositor,
    root: ContainerVisual,
    _target: DesktopWindowTarget,
    visuals: [SpriteVisual; 2], // glass, content
    fill_visual: ShapeVisual,
    fill: CompositionColorBrush,
    paths: [CompositionPathGeometry; 3], // glass clip, fill shape, content clip
    _surface: CompositionDrawingSurface,
    interop: ICompositionDrawingSurfaceInterop,
}

/// Equaliser: rounded bars drawn and animated by the compositor. Heights are set a few dozen
/// times a second from the audio level; DWM eases between them, so nothing here redraws.
struct Bars {
    visual: ShapeVisual,
    geos: Vec<CompositionRoundedRectangleGeometry>,
    shapes: Vec<CompositionSpriteShape>,
    brush: CompositionColorBrush,
    ease: CompositionEasingFunction,
    /// Bar width and full height (px) of the current layout.
    dims: Cell<(f32, f32)>,
}

pub struct Gfx {
    factory: ID2D1Factory1,
    dwrite: IDWriteFactory,
    res: ID2D1DeviceContext, // resource creation (brushes, bitmaps, command lists)
    dc: RefCell<Option<ID2D1DeviceContext>>, // the surface's DC while drawing
    scene: Scene,
    brush: ID2D1SolidColorBrush,
    cap: ID2D1StrokeStyle,
    formats: RefCell<HashMap<(u32, i32, u8, bool), IDWriteTextFormat>>,
    ui_font: HSTRING,
    icon_font: HSTRING,
    pub alpha: Cell<f32>,
    /// Light mode, 0..1: neutral inks flip (white text turns near-black, black turns near-white)
    /// while colours and images stay. Only the open notch sets it.
    pub light: Cell<f32>,
    xf: Cell<Matrix3x2>,
    base: Cell<Matrix3x2>,
    px: Cell<(u32, u32)>,
    /// Last outline key: skip rebuilding the composition path when nothing moved.
    shape_key: Cell<[f32; 11]>,
    /// DirectWrite layouts reused across frames (text rarely changes).
    layouts: RefCell<HashMap<(String, u32, i32, u8, bool, u32, u32), IDWriteTextLayout>>,
    /// Where the compositor bars should be this frame (set during drawing).
    pub bars_at: Cell<Option<([f32; 4], Rgba)>>,
    /// The equaliser, made on first use (only the notch ever shows one).
    bars: RefCell<Option<Bars>>,
    /// The equaliser is on screen (its level meter should run).
    pub bars_on: Cell<bool>,
    /// The Gaussian blur effect, made once and reused by every blurred transition.
    blur: RefCell<Option<ID2D1Effect>>,
}

/// The position nearest `v` (DIPs, drawn `off` further on) that lands on a whole pixel at scale `s`.
/// Halves (rows at 150 %) always go up: left to float noise, a row would hop while its list scrolls.
fn on_pixel(v: f32, off: f32, s: f32) -> f32 {
    ((v + off) * s + 0.02).round() / s - off
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn color(c: Rgba) -> Color {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color { A: b(c[3]), R: b(c[0]), G: b(c[1]), B: b(c[2]) }
}

type WaitClock = unsafe extern "system" fn(u32, *const isize, u32) -> u32;

thread_local! {
    static CLOCK: Option<WaitClock> = unsafe {
        LoadLibraryW(windows::core::w!("dcomp.dll")).ok().and_then(|m| {
            GetProcAddress(m, windows::core::s!("DCompositionWaitForCompositorClock")).map(|f| std::mem::transmute::<_, WaitClock>(f))
        })
    };
}

/// Block until the next compositor frame (Windows 11 compositor clock; DwmFlush on 10).
pub fn wait_vblank() {
    CLOCK.with(|c| unsafe {
        match c {
            Some(f) => {
                f(0, std::ptr::null(), 32);
            }
            None => {
                let _ = DwmFlush();
            }
        }
    });
}

/// One GPU device, Direct2D device, compositor and dispatcher queue per UI thread, shared by
/// every window (notch, Settings, the rebuild after a DPI change). Each Direct3D device costs the
/// GPU driver tens of MB and, on NVIDIA, a few dozen worker threads; one is plenty.
#[derive(Clone)]
struct Shared {
    d3d: ID3D11Device,
    factory: ID2D1Factory1,
    device: ID2D1Device,
    compositor: Compositor,
    gdev: CompositionGraphicsDevice,
    _queue: Option<DispatcherQueueController>,
}

thread_local! {
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

/// The thread's shared devices, made on first use and remade if the GPU was reset.
fn shared() -> Result<Shared> {
    if let Some(s) = SHARED.with(|c| c.borrow().clone()) {
        if unsafe { s.d3d.GetDeviceRemovedReason() }.is_ok() {
            return Ok(s);
        }
    }
    unsafe {
        let mut d3d = None;
        // We draw from one thread: the driver's own worker threads (dozens on NVIDIA) buy nothing.
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        if D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None).is_err() {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
        }
        let d3d: ID3D11Device = d3d.ok_or_else(windows::core::Error::empty)?;
        let dxgi: IDXGIDevice = d3d.cast()?;
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&D2D1_FACTORY_OPTIONS::default()))?;
        let device = factory.CreateDevice(&dxgi)?;
        let queue = match windows::System::DispatcherQueue::GetForCurrentThread() {
            Ok(_) => None,
            Err(_) => Some(CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })?),
        };
        let compositor = Compositor::new()?;
        let gdev = compositor.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&device)?;
        // Keep an older queue alive if one exists: its compositor's visuals may still be shown.
        let old_queue = SHARED.with(|c| c.borrow_mut().take()).and_then(|s| s._queue);
        let s = Shared { d3d, factory, device, compositor, gdev, _queue: queue.or(old_queue) };
        SHARED.with(|c| *c.borrow_mut() = Some(s.clone()));
        Ok(s)
    }
}

/// The thread's compositor (every window's visuals come from it).
pub fn compositor() -> Result<Compositor> {
    Ok(shared()?.compositor)
}

/// A composition surface holding `px` (premultiplied BGRA, `w` × `h`) pixel for pixel.
pub fn image_surface(w: u32, h: u32, px: &[u8]) -> Result<CompositionDrawingSurface> {
    let s = shared()?;
    unsafe {
        let surface = s.gdev.CreateDrawingSurface(windows::Foundation::Size { Width: w as f32, Height: h as f32 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        let mut off = POINT::default();
        let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut off)?;
        // 96 DPI: one DIP per pixel. The surface may sit inside an atlas at `off`.
        dc.SetDpi(96.0, 96.0);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let bmp = dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr().cast()), w * 4, &props);
        if let Ok(b) = &bmp {
            let to = rect(off.x as f32, off.y as f32, w as f32, h as f32);
            dc.DrawBitmap(b, Some(&to), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
        }
        interop.EndDraw()?;
        bmp?;
        Ok(surface)
    }
}

/// A composition path from a Direct2D path that `build` draws (pixels).
pub fn path(build: impl FnOnce(&ID2D1GeometrySink)) -> Result<CompositionPath> {
    let s = shared()?;
    unsafe {
        let g = s.factory.CreatePathGeometry()?;
        let sink = g.Open()?;
        build(&sink);
        sink.Close()?;
        let src: IGeometrySource2D = GeometrySource(g.cast()?).into();
        CompositionPath::Create(&src)
    }
}

/// `text` (`px` pixels high, semibold) in `ink` on a pill of `pill`, drawn once into a surface:
/// (surface, width, height) in pixels.
pub fn label_surface(text: &str, px: f32, ink: Rgba, pill: Rgba) -> Result<(CompositionDrawingSurface, f32, f32)> {
    let s = shared()?;
    let d2d = |c: Rgba| D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] };
    unsafe {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let family = pick_font(&dw, &["Segoe UI Variable Text", "Segoe UI"]);
        let f = dw.CreateTextFormat(&family, None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, windows::core::w!("en-us"))?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let l = dw.CreateTextLayout(&wide, &f, 10_000.0, px * 2.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let (pad_x, pad_y) = ((px * 0.85).round(), (px * 0.45).round());
        let (w, h) = ((m.width + pad_x * 2.0).ceil(), (m.height + pad_y * 2.0).ceil());
        let surface = s.gdev.CreateDrawingSurface(windows::Foundation::Size { Width: w, Height: h }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        let mut off = POINT::default();
        let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut off)?;
        dc.SetDpi(96.0, 96.0);
        // The surface may sit inside an atlas at `off`.
        dc.SetTransform(&Matrix3x2::translation(off.x as f32, off.y as f32));
        dc.Clear(Some(&D2D1_COLOR_F::default()));
        if let Ok(b) = dc.CreateSolidColorBrush(&d2d(pill), None) {
            dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(0.0, 0.0, w, h), radiusX: h / 2.0, radiusY: h / 2.0 }, &b);
            b.SetColor(&d2d(ink));
            dc.DrawTextLayout(Vector2 { X: pad_x, Y: pad_y }, &l, &b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        dc.SetTransform(&Matrix3x2::identity());
        interop.EndDraw()?;
        Ok((surface, w, h))
    }
}

impl Gfx {
    pub fn new(hwnd: HWND, px_w: u32, px_h: u32) -> Result<Self> {
        unsafe {
            let Shared { factory, device, compositor, gdev, .. } = shared()?;
            let queue: Option<DispatcherQueueController> = None; // owned by `Shared` for the thread's life
            let res = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let target = compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, true)?;
            let surface = gdev.CreateDrawingSurface(
                windows::Foundation::Size { Width: px_w as f32, Height: px_h as f32 },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )?;
            let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;

            let size = WVec2 { X: px_w as f32, Y: px_h as f32 };
            let root = compositor.CreateContainerVisual()?;
            root.SetSize(size)?;
            let paths = [compositor.CreatePathGeometry()?, compositor.CreatePathGeometry()?, compositor.CreatePathGeometry()?];

            // Frosted glass: DWM blurs whatever is behind the window.
            let on = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4);
            let glass = compositor.CreateSpriteVisual()?;
            glass.SetSize(size)?;
            glass.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
            glass.SetClip(&compositor.CreateGeometricClipWithGeometry(&paths[0])?)?;
            glass.SetIsVisible(false)?;

            let fill_visual = compositor.CreateShapeVisual()?;
            fill_visual.SetSize(size)?;
            let fill = compositor.CreateColorBrushWithColor(Color { A: 255, R: 0, G: 0, B: 0 })?;
            let shape = compositor.CreateSpriteShapeWithGeometry(&paths[1])?;
            shape.SetFillBrush(&fill)?;
            fill_visual.Shapes()?.Append(&shape)?;

            let content = compositor.CreateSpriteVisual()?;
            content.SetSize(size)?;
            let sb = compositor.CreateSurfaceBrushWithSurface(&surface)?;
            sb.SetStretch(CompositionStretch::None)?;
            sb.SetHorizontalAlignmentRatio(0.0)?;
            sb.SetVerticalAlignmentRatio(0.0)?;
            content.SetBrush(&sb)?;
            content.SetClip(&compositor.CreateGeometricClipWithGeometry(&paths[2])?)?;

            let kids = root.Children()?;
            kids.InsertAtTop(&glass)?;
            kids.InsertAtTop(&fill_visual)?;
            kids.InsertAtTop(&content)?;
            target.SetRoot(&root)?;

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let ui_font = pick_font(&dwrite, &["Segoe UI Variable Display", "Segoe UI Variable Text", "Segoe UI"]);
            let icon_font = pick_font(&dwrite, &["Segoe Fluent Icons", "Segoe MDL2 Assets"]);
            let brush = res.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)?;
            let cap_props = D2D1_STROKE_STYLE_PROPERTIES1 { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() };
            let cap: ID2D1StrokeStyle = factory.CreateStrokeStyle(&cap_props, None)?.cast()?;

            Ok(Self {
                factory,
                dwrite,
                res,
                dc: RefCell::new(None),
                scene: Scene { _queue: queue, _compositor: compositor, root, _target: target, visuals: [glass, content], fill_visual, fill, paths, _surface: surface, interop },
                brush,
                cap,
                formats: RefCell::new(HashMap::new()),
                ui_font,
                icon_font,
                alpha: Cell::new(1.0),
                light: Cell::new(0.0),
                xf: Cell::new(Matrix3x2::identity()),
                base: Cell::new(Matrix3x2::identity()),
                px: Cell::new((px_w, px_h)),
                shape_key: Cell::new([f32::NAN; 11]),
                layouts: RefCell::new(HashMap::new()),
                bars_at: Cell::new(None),
                bars: RefCell::new(None),
                bars_on: Cell::new(false),
                blur: RefCell::new(None),
            })
        }
    }

    pub fn resize(&self, px_w: u32, px_h: u32) -> Result<()> {
        if self.px.get() == (px_w, px_h) {
            return Ok(());
        }
        self.px.set((px_w, px_h));
        let size = WVec2 { X: px_w as f32, Y: px_h as f32 };
        unsafe { self.scene.interop.Resize(SIZE { cx: px_w as i32, cy: px_h as i32 })? };
        for v in &self.scene.visuals {
            v.SetSize(size)?;
        }
        self.scene.fill_visual.SetSize(size)?;
        if let Some(b) = self.bars.borrow().as_ref() {
            b.visual.SetSize(size)?;
        }
        Ok(())
    }

    /// Update the island outline (pixel units), its tint and how much frosted
    /// glass shows through. All three land in the same composition commit.
    /// `key` identifies the outline (x, w, h, r, scale, two bubble splits) + tint. Compared
    /// with the last *applied* key, so many tiny steps still add up to a rebuild.
    pub fn shape_changed(&self, key: [f32; 7], tint: Rgba) -> Option<[f32; 11]> {
        let k = [key[0], key[1], key[2], key[3], key[4], key[5], key[6], tint[0], tint[1], tint[2], tint[3]];
        let old = self.shape_key.get();
        old.iter().zip(k.iter()).any(|(a, b)| (a - b).abs() > 0.01 || a.is_nan()).then_some(k)
    }

    pub fn shape_applied(&self, key: [f32; 11]) {
        self.shape_key.set(key);
    }

    pub fn set_shape(&self, outline: &ID2D1Geometry, tint: Rgba, glass: f32) -> Result<()> {
        self.set_shapes([outline, outline, outline], tint, glass)
    }

    /// Like `set_shape` with separate outlines for the glass clip, the fill and the content clip.
    /// Composition clips and shapes draw without anti-aliasing: the notch keeps their edges off
    /// its visible outline (glass inset, content outset) and paints the body with Direct2D.
    pub fn set_shapes(&self, outlines: [&ID2D1Geometry; 3], tint: Rgba, glass: f32) -> Result<()> {
        // One composition path per distinct outline (they are rebuilt every animated frame).
        let mut made: Vec<(&ID2D1Geometry, CompositionPath)> = Vec::with_capacity(3);
        for (p, o) in self.scene.paths.iter().zip(outlines) {
            let path = match made.iter().find(|m| std::ptr::eq(m.0, o)) {
                Some(m) => m.1.clone(),
                None => {
                    let src: IGeometrySource2D = GeometrySource(o.clone()).into();
                    let path = CompositionPath::Create(&src)?;
                    made.push((o, path.clone()));
                    path
                }
            };
            p.SetPath(&path)?;
        }
        self.scene.fill.SetColor(color(tint))?;
        let g = &self.scene.visuals[0];
        g.SetIsVisible(glass > 0.01)?;
        g.SetOpacity(glass.clamp(0.0, 1.0))?;
        Ok(())
    }

    /// Starts a frame. Returns false if the surface can't be drawn right now.
    pub fn begin(&self, scale: f32) -> bool {
        let mut off = POINT::default();
        let Ok(dc) = (unsafe { self.scene.interop.BeginDraw::<ID2D1DeviceContext>(None, &mut off) }) else { return false };
        unsafe {
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        }
        // The surface may live inside an atlas; shift by its offset (pixels → DIPs).
        let base = Matrix3x2::translation(off.x as f32 / scale, off.y as f32 / scale);
        *self.dc.borrow_mut() = Some(dc);
        self.base.set(base);
        self.alpha.set(1.0);
        self.set_xf(Matrix3x2::identity());
        true
    }

    /// Ends the frame. The composition commit carries it to the screen.
    pub fn end(&self) -> Result<()> {
        self.dc.borrow_mut().take();
        unsafe { self.scene.interop.EndDraw() }
    }

    fn dc(&self) -> ID2D1DeviceContext {
        self.dc.borrow().clone().unwrap_or_else(|| self.res.clone())
    }

    // ---------- state ----------

    /// Set the content transform (relative to the surface base offset).
    pub fn set_xf(&self, m: Matrix3x2) {
        self.xf.set(m);
        unsafe { self.dc().SetTransform(&(m * self.base.get())) };
    }

    /// Scale around (cx, cy) then translate by (dx, dy), composed on the current transform.
    pub fn push_xf(&self, scale: f32, cx: f32, cy: f32, dx: f32, dy: f32) -> Matrix3x2 {
        let old = self.xf.get();
        let m = Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: cx - cx * scale + dx, M32: cy - cy * scale + dy };
        self.set_xf(m * old);
        old
    }

    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.dc().PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.dc().PopAxisAlignedClip() };
    }

    /// Draw `f` with a Gaussian blur (SwiftUI-style blur transitions). Cheap
    /// pass-through when the radius is negligible.
    pub fn blurred<R>(&self, radius: f32, f: impl FnOnce() -> R) -> R {
        if radius < 0.25 {
            return f();
        }
        let dc = self.dc();
        let (Ok(target), Ok(list)) = (unsafe { dc.GetTarget() }, unsafe { self.res.CreateCommandList() }) else { return f() };
        unsafe { dc.SetTarget(&list) };
        let r = f();
        unsafe {
            dc.SetTarget(&target);
            if list.Close().is_ok() {
                let cached = self.blur.borrow().clone();
                let fx = match cached {
                    Some(fx) => Ok(fx),
                    None => self.res.CreateEffect(&CLSID_D2D1GaussianBlur).inspect(|fx| *self.blur.borrow_mut() = Some(fx.clone())),
                };
                if let Ok(fx) = fx {
                    fx.SetInput(0, &list, true);
                    let _ = fx.SetValue(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &radius.to_le_bytes());
                    let _ = fx.SetValue(D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32).to_le_bytes());
                    // The list already contains world transforms: draw it untransformed.
                    dc.SetTransform(&Matrix3x2::identity());
                    if let Ok(img) = fx.cast::<ID2D1Image>() {
                        dc.DrawImage(&img, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                    }
                    dc.SetTransform(&(self.xf.get() * self.base.get()));
                }
            }
        }
        r
    }

    /// `c` as drawn in the current light amount (see `light`).
    pub fn ink(&self, c: Rgba) -> Rgba {
        let t = self.light.get();
        if t <= 0.0 || (c[0] - c[1]).abs() > 0.03 || (c[1] - c[2]).abs() > 0.03 {
            return c;
        }
        let flip = |v: f32| v + (0.96 - 0.88 * v - v) * t;
        [flip(c[0]), flip(c[1]), flip(c[2]), c[3]]
    }

    fn paint(&self, c: Rgba) -> &ID2D1SolidColorBrush {
        let c = self.ink(c);
        let a = c[3] * self.alpha.get();
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a }) };
        &self.brush
    }

    // ---------- shapes ----------

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
        unsafe { self.dc().FillRectangle(&rect(x, y, w, h), self.paint(c)) };
    }

    pub fn fill_rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.dc().FillRoundedRectangle(&rr, self.paint(c)) };
    }

    pub fn stroke_rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: Rgba) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.dc().DrawRoundedRectangle(&rr, self.paint(c), width, None) };
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let e = D2D1_ELLIPSE { point: v2(cx, cy), radiusX: r, radiusY: r };
        unsafe { self.dc().FillEllipse(&e, self.paint(c)) };
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, width: f32, c: Rgba) {
        let e = D2D1_ELLIPSE { point: v2(cx, cy), radiusX: r, radiusY: r };
        unsafe { self.dc().DrawEllipse(&e, self.paint(c), width, None) };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Rgba) {
        unsafe { self.dc().DrawLine(v2(x0, y0), v2(x1, y1), self.paint(c), width, &self.cap) };
    }

    pub fn geometry(&self, build: impl FnOnce(&ID2D1GeometrySink)) -> Option<ID2D1PathGeometry> {
        unsafe {
            let g = self.factory.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            build(&sink);
            sink.Close().ok()?;
            g.cast().ok()
        }
    }

    /// Union of two shapes (the notch and a bubble splitting off it).
    pub fn union(&self, a: &ID2D1Geometry, b: &ID2D1Geometry) -> Option<ID2D1Geometry> {
        unsafe {
            let g = self.factory.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            a.CombineWithGeometry(b, D2D1_COMBINE_MODE_UNION, None, 0.25, &sink).ok()?;
            sink.Close().ok()?;
            g.cast().ok()
        }
    }

    /// Stroke with a vertical gradient (glass rim light: bright on top, fading down).
    pub fn stroke_gradient(&self, g: &ID2D1PathGeometry, width: f32, top: f32, bottom: f32, c0: Rgba, c1: Rgba) {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let col = |[r, g, b, a]: Rgba| D2D1_COLOR_F { r, g, b, a };
        let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: col(c0) }, D2D1_GRADIENT_STOP { position: 1.0, color: col(c1) }];
        unsafe {
            if let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(0.0, top), endPoint: v2(0.0, bottom) };
                if let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &stops) {
                    brush.SetOpacity(self.alpha.get());
                    dc.DrawGeometry(g, &brush, width, &self.cap);
                }
            }
        }
    }

    /// Stroke with a linear gradient from `from` to `to` (a glass rim lit along a diagonal).
    pub fn stroke_linear(&self, g: &ID2D1PathGeometry, width: f32, from: Vector2, to: Vector2, stops: &[(f32, Rgba)]) {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|&(position, [r, g, b, a])| D2D1_GRADIENT_STOP { position, color: D2D1_COLOR_F { r, g, b, a } }).collect();
        unsafe {
            if let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: from, endPoint: to };
                if let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &stops) {
                    brush.SetOpacity(self.alpha.get());
                    dc.DrawGeometry(g, &brush, width, &self.cap);
                }
            }
        }
    }

    /// Start a layer whose content fades to transparent over `f` DIPs at the top and/or bottom
    /// edge of (x, y, w, h): a scroll edge where content really dissolves (opacity mask), not
    /// a painted strip. `top`/`bottom` 0..1 is how strong each fade is. Pair with `pop_layer`.
    #[allow(clippy::too_many_arguments)]
    pub fn push_fade(&self, x: f32, y: f32, w: f32, h: f32, f: f32, top: f32, bottom: f32) -> bool {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let k = (f / h.max(1.0)).clamp(0.0, 0.5);
        let a = |v: f32| D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: v };
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: a(1.0 - top.clamp(0.0, 1.0)) },
            D2D1_GRADIENT_STOP { position: k, color: a(1.0) },
            D2D1_GRADIENT_STOP { position: 1.0 - k, color: a(1.0) },
            D2D1_GRADIENT_STOP { position: 1.0, color: a(1.0 - bottom.clamp(0.0, 1.0)) },
        ];
        unsafe {
            let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return false };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(x, y), endPoint: v2(x, y + h) };
            let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &stops) else { return false };
            let Ok(brush) = brush.cast::<ID2D1Brush>() else { return false };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect(x, y, w, h),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(Some(brush)),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            dc.PushLayer(&params, None);
            // The layer holds its own reference; release ours.
            drop(std::mem::ManuallyDrop::into_inner(params.opacityBrush));
        }
        true
    }

    pub fn pop_layer(&self) {
        unsafe { self.dc().PopLayer() };
    }

    /// Makes everything already drawn inside `g` transparent again (what is under the content layer
    /// shows: a shadow drawn first stays outside the glass it belongs to).
    pub fn clear_geom(&self, g: &ID2D1PathGeometry) {
        let dc = self.dc();
        unsafe {
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            dc.FillGeometry(g, self.paint([0.0; 4]), None);
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        }
    }

    pub fn fill_geom(&self, g: &ID2D1PathGeometry, c: Rgba) {
        unsafe { self.dc().FillGeometry(g, self.paint(c), None) };
    }

    pub fn fill_gradient(&self, g: &ID2D1PathGeometry, from: Vector2, to: Vector2, stops: &[(f32, Rgba)]) {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|&(position, [r, g, b, a])| D2D1_GRADIENT_STOP { position, color: D2D1_COLOR_F { r, g, b, a } }).collect();
        unsafe {
            if let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: from, endPoint: to };
                if let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &stops) {
                    brush.SetOpacity(self.alpha.get());
                    dc.FillGeometry(g, &brush, None);
                }
            }
        }
    }

    pub fn glow(&self, x: f32, y: f32, r: f32, [red, green, blue, alpha]: Rgba) {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let color = |a| D2D1_COLOR_F { r: red, g: green, b: blue, a };
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: color(alpha) },
            D2D1_GRADIENT_STOP { position: 0.42, color: color(alpha * 0.50) },
            D2D1_GRADIENT_STOP { position: 1.0, color: color(0.0) },
        ];
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: v2(x, y),
            gradientOriginOffset: v2(0.0, 0.0),
            radiusX: r,
            radiusY: r,
        };
        unsafe {
            if let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
                if let Ok(brush) = rt.CreateRadialGradientBrush(&props, None, &stops) {
                    brush.SetOpacity(self.alpha.get());
                    dc.FillEllipse(&D2D1_ELLIPSE { point: v2(x, y), radiusX: r, radiusY: r }, &brush);
                }
            }
        }
    }

    pub fn stroke_geom(&self, g: &ID2D1PathGeometry, width: f32, c: Rgba) {
        unsafe { self.dc().DrawGeometry(g, self.paint(c), width, &self.cap) };
    }

    /// Progress ring starting at 12 o'clock, clockwise. `frac` in 0..=1.
    pub fn arc(&self, cx: f32, cy: f32, r: f32, width: f32, frac: f32, c: Rgba) {
        let frac = frac.clamp(0.0, 1.0);
        if frac <= 0.0005 {
            return;
        }
        if frac >= 0.9995 {
            return self.stroke_circle(cx, cy, r, width, c);
        }
        let a = frac * std::f32::consts::TAU;
        let end = v2(cx + r * a.sin(), cy - r * a.cos());
        if let Some(g) = self.geometry(|s| unsafe {
            s.BeginFigure(v2(cx, cy - r), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: end,
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if frac > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            self.stroke_geom(&g, width, c);
        }
    }

    // ---------- text ----------

    fn format(&self, size: f32, weight: i32, align: Align, icon: bool) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as u32, weight, align as u8, icon);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Some(f.clone());
        }
        unsafe {
            let family = if icon { &self.icon_font } else { &self.ui_font };
            let f = self
                .dwrite
                .CreateTextFormat(family, None, DWRITE_FONT_WEIGHT(weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, windows::core::w!("en-us"))
                .ok()?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if !icon {
                if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&f) {
                    let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    let _ = f.SetTrimming(&t, &sign);
                }
            }
            self.formats.borrow_mut().insert(key, f.clone());
            Some(f)
        }
    }

    fn layout(&self, s: &str, size: f32, weight: i32, align: Align, icon: bool, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let key = (s.to_string(), (size * 10.0) as u32, weight, align as u8, icon, (w * 4.0) as u32, (h * 4.0) as u32);
        if let Some(l) = self.layouts.borrow().get(&key) {
            return Some(l.clone());
        }
        let f = self.format(size, weight, align, icon)?;
        let wide: Vec<u16> = s.encode_utf16().collect();
        let l = unsafe { self.dwrite.CreateTextLayout(&wide, &f, w.max(1.0), h.max(1.0)).ok()? };
        let mut cache = self.layouts.borrow_mut();
        if cache.len() > 600 {
            cache.clear(); // crude but bounded; refills from the visible strings
        }
        cache.insert(key, l.clone());
        Some(l)
    }

    /// Show/position the equaliser (DIP rect: x, centre y, height, opacity) or hide it.
    pub fn apply_bars(&self, scale: f32) {
        let want = self.bars_at.take();
        let mut slot = self.bars.borrow_mut();
        let Some(([x, cy, h, op], c)) = want else {
            if let Some(b) = slot.as_ref() {
                let _ = b.visual.SetIsVisible(false);
            }
            self.bars_on.set(false);
            return;
        };
        if slot.is_none() {
            *slot = self.make_bars().ok();
        }
        let Some(b) = slot.as_ref() else { return };
        let _ = (|| -> Result<()> {
            // Whole device pixels: crisp edges at any scale.
            let bw = (3.0 * scale).round().max(2.0);
            let step = (6.0 * scale).round();
            let full = (h * scale).round();
            let (x0, cyp) = ((x * scale).round(), (cy * scale).round());
            let fresh = b.dims.get() != (bw, full);
            for (i, (g, sh)) in b.geos.iter().zip(&b.shapes).enumerate() {
                sh.SetOffset(WVec2 { X: x0 + i as f32 * step, Y: cyp })?;
                if fresh {
                    g.SetCornerRadius(WVec2 { X: bw / 2.0, Y: bw / 2.0 })?;
                    g.SetSize(WVec2 { X: bw, Y: bw })?;
                }
            }
            b.dims.set((bw, full));
            b.visual.SetOpacity(op)?;
            b.visual.SetIsVisible(op > 0.01)?;
            b.brush.SetColor(color(c))
        })();
        self.bars_on.set(op > 0.01);
    }

    /// Bar heights (0 = a dot, 1 = full), eased by the compositor over `ms`.
    pub fn bar_levels(&self, levels: &[f32; 5], ms: u32) {
        let slot = self.bars.borrow();
        let Some(b) = slot.as_ref() else { return };
        let (bw, full) = b.dims.get();
        let _ = (|| -> Result<()> {
            for (g, l) in b.geos.iter().zip(levels) {
                let a = self.scene._compositor.CreateVector2KeyFrameAnimation()?;
                a.InsertKeyFrameWithEasingFunction(1.0, WVec2 { X: bw, Y: bw + (full - bw).max(0.0) * l.clamp(0.0, 1.0) }, &b.ease)?;
                a.SetDuration(windows::Foundation::TimeSpan { Duration: ms as i64 * 10_000 })?;
                g.StartAnimation(&HSTRING::from("Size"), &a)?;
            }
            Ok(())
        })();
    }

    fn make_bars(&self) -> Result<Bars> {
        let comp = &self.scene._compositor;
        let visual = comp.CreateShapeVisual()?;
        let (w, h) = self.px.get();
        visual.SetSize(WVec2 { X: w as f32, Y: h as f32 })?;
        let brush = comp.CreateColorBrushWithColor(Color { A: 255, R: 255, G: 255, B: 255 })?;
        // Each bar stays centred on its line as it grows: offset = -height / 2, kept by DWM.
        let centre = comp.CreateExpressionAnimationWithExpression(&HSTRING::from("Vector2(0, -this.Target.Size.Y * 0.5)"))?;
        let (mut geos, mut shapes) = (Vec::new(), Vec::new());
        for _ in 0..5 {
            let g = comp.CreateRoundedRectangleGeometry()?;
            g.StartAnimation(&HSTRING::from("Offset"), &centre)?;
            let sh = comp.CreateSpriteShapeWithGeometry(&g)?;
            sh.SetFillBrush(&brush)?;
            visual.Shapes()?.Append(&sh)?;
            geos.push(g);
            shapes.push(sh);
        }
        visual.SetIsVisible(false)?;
        self.scene.root.Children()?.InsertAtTop(&visual)?;
        let ease: CompositionEasingFunction = comp.CreateLinearEasingFunction()?.cast()?;
        Ok(Bars { visual, geos, shapes, brush, ease, dims: Cell::new((0.0, 0.0)) })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: i32, align: Align, c: Rgba) {
        if s.is_empty() || self.alpha.get() <= 0.002 {
            return;
        }
        if let Some(l) = self.layout(s, size, weight, align, false, w, h) {
            unsafe { self.dc().DrawTextLayout(v2(x, y), &l, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
        }
    }

    /// Word-wrapped, top-aligned text. Returns the height it takes; `draw: false` only measures.
    #[allow(clippy::too_many_arguments)]
    pub fn text_wrapped(&self, s: &str, x: f32, y: f32, w: f32, size: f32, weight: i32, c: Rgba, draw: bool) -> f32 {
        let Some(f) = self.format(size, weight, Align::Left, false) else { return 0.0 };
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.dwrite.CreateTextLayout(&wide, &f, w.max(1.0), 10_000.0) else { return 0.0 };
            let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            if draw && !s.is_empty() && self.alpha.get() > 0.002 {
                self.dc().DrawTextLayout(v2(x, y), &l, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
            }
            m.height
        }
    }

    /// Caret position (x, y, line height) after UTF-16 index `idx` in word-wrapped text laid
    /// out like `text_wrapped` (DirectWrite's own hit testing, so it matches what's drawn).
    pub fn caret_pos(&self, s: &str, w: f32, size: f32, idx: usize) -> (f32, f32, f32) {
        let Some(f) = self.format(size, REGULAR, Align::Left, false) else { return (0.0, 0.0, size * 1.3) };
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(l) = self.dwrite.CreateTextLayout(&wide, &f, w.max(1.0), 10_000.0) else { return (0.0, 0.0, size * 1.3) };
            let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let (mut x, mut y) = (0.0f32, 0.0f32);
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            if l.HitTestTextPosition(idx.min(wide.len()) as u32, false, &mut x, &mut y, &mut m).is_ok() {
                (x, y, m.height.max(size))
            } else {
                (0.0, 0.0, size * 1.3)
            }
        }
    }

    /// Width of a single line of text in DIPs.
    pub fn measure(&self, s: &str, size: f32, weight: i32) -> f32 {
        let Some(l) = self.layout(s, size, weight, Align::Left, false, 4096.0, 100.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut m);
        }
        m.widthIncludingTrailingWhitespace
    }

    /// Icon-font glyph centered on (cx, cy).
    pub fn icon(&self, glyph: char, cx: f32, cy: f32, size: f32, c: Rgba) {
        self.icon_w(glyph, cx, cy, size, REGULAR, c);
    }

    /// An icon at a given weight. The icon font has one weight; DirectWrite emboldens it.
    pub fn icon_w(&self, glyph: char, cx: f32, cy: f32, size: f32, weight: i32, c: Rgba) {
        if self.alpha.get() <= 0.002 {
            return;
        }
        let box_ = size * 2.0;
        if let Some(l) = self.layout(&glyph.to_string(), size, weight, Align::Center, true, box_, box_) {
            // No pixel snapping: icons animate (press, pop) and snapping makes them jitter.
            unsafe { self.dc().DrawTextLayout(v2(cx - size, cy - size), &l, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_NO_SNAP) };
        }
    }

    // ---------- images ----------

    fn bitmap(&self, img: &Image) -> Option<ID2D1Bitmap1> {
        if let Some(b) = img.bmp.borrow().as_ref() {
            return Some(b.clone());
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let b = unsafe { self.res.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(img.px.as_ptr().cast()), img.w * 4, &props).ok()? };
        *img.bmp.borrow_mut() = Some(b.clone());
        Some(b)
    }

    /// Pixels per DIP of the surface being drawn.
    fn scale(&self) -> f32 {
        let (mut x, mut y) = (96.0, 96.0);
        unsafe { self.dc().GetDpi(&mut x, &mut y) };
        x / 96.0
    }

    /// `v` DIPs as a whole number of pixels. A list scrolled by this moves as one piece: icons and
    /// text each settle on whole pixels, so on a fraction they'd step at different moments and shake.
    pub fn whole(&self, v: f32) -> f32 {
        on_pixel(v, 0.0, self.scale())
    }

    /// An app's icon, `side` DIPs square: whole (its own shape, no rounded clip cutting its
    /// corners) and pixel for pixel, so it is sharp; free while it is being scaled. Resampled
    /// once per size and kept.
    pub fn app_icon(&self, img: &Image, x: f32, y: f32, side: f32) {
        let s = self.scale();
        let n = (side * s).round().max(1.0);
        let mut fit = img.fit.borrow_mut();
        if fit.as_ref().is_none_or(|f| f.0 != n as u32) {
            let (w, h, px) = crate::sys::resized(img.w, img.h, &img.px, n as u32).unwrap_or_else(|| (img.w, img.h, img.px.clone()));
            *fit = Some((n as u32, Box::new(Image::new(w, h, px))));
        }
        let Some(icon) = fit.as_ref().map(|f| &f.1) else { return };
        let Some(bmp) = self.bitmap(icon) else { return };
        let k = n / icon.w.max(icon.h) as f32; // above 1 only for art smaller than this
        let (w, h) = (icon.w as f32 * k / s, icon.h as f32 * k / s);
        let (mut x, mut y) = (x + (side - w) / 2.0, y + (side - h) / 2.0);
        let t = self.xf.get() * self.base.get();
        if (t.M11 - 1.0).abs() < 1e-3 {
            (x, y) = (on_pixel(x, t.M31, s), on_pixel(y, t.M32, s));
        }
        unsafe { self.dc().DrawBitmap(&bmp, Some(&rect(x, y, w, h)), self.alpha.get(), D2D1_INTERPOLATION_MODE_LINEAR, None, None) };
    }

    /// Image cover-fit into a rounded rect.
    #[allow(clippy::too_many_arguments)]
    pub fn image(&self, img: &Image, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32) {
        let Some(bmp) = self.bitmap(img) else { return };
        let s = (w / img.w as f32).max(h / img.h as f32);
        let ox = x + (w - img.w as f32 * s) / 2.0;
        let oy = y + (h - img.h as f32 * s) / 2.0;
        unsafe {
            if r <= 0.0 {
                // Not through a brush: this way the cubic filter sees every source pixel, and an
                // icon on whole pixels comes out as sharp as its art.
                let (sw, sh) = (w / s, h / s);
                let (sx, sy) = ((img.w as f32 - sw) / 2.0, (img.h as f32 - sh) / 2.0);
                self.dc().DrawBitmap(&bmp, Some(&rect(x, y, w, h)), opacity * self.alpha.get(), D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&rect(sx, sy, sw, sh)), None);
                return;
            }
            let props = D2D1_BRUSH_PROPERTIES {
                opacity: opacity * self.alpha.get(),
                transform: Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: ox, M32: oy },
            };
            let bp = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            };
            if let Ok(brush) = self.res.CreateBitmapBrush(&bmp, Some(&bp), Some(&props)) {
                let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
                self.dc().FillRoundedRectangle(&rr, &brush);
            }
        }
    }
}

fn pick_font(dwrite: &IDWriteFactory, names: &[&str]) -> HSTRING {
    unsafe {
        let mut coll = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_ok() {
            if let Some(coll) = coll {
                for n in names {
                    let h = HSTRING::from(*n);
                    let (mut idx, mut exists) = (0u32, BOOL(0));
                    if coll.FindFamilyName(PCWSTR(h.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool() {
                        return h;
                    }
                }
            }
        }
    }
    HSTRING::from(*names.last().unwrap_or(&"Segoe UI"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_scrolled_list_moves_as_one_piece() {
        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            // Rows 34 apart, scrolled by an easing fraction: every icon moves by the same pixels.
            let icon = |row: i32, scroll: f32| (super::on_pixel(50.0 + row as f32 * 34.0 + 5.0 - super::on_pixel(scroll, 0.0, s), 0.0, s) * s).round() as i32;
            for k in 1..400 {
                let (was, now) = ((k - 1) as f32 * 0.37, k as f32 * 0.37);
                let by: Vec<i32> = (0..12).map(|r| icon(r, now) - icon(r, was)).collect();
                assert!(by.iter().all(|d| *d == by[0] && *d <= 0), "{s}: {by:?} at {now}");
            }
        }
    }

    #[test]
    fn icons_land_on_whole_pixels() {
        for s in [1.0f32, 1.25, 1.5, 2.0] {
            for (v, off) in [(16.0f32, 0.0f32), (33.3, 7.0), (101.5, 2.0 / s)] {
                let p = (super::on_pixel(v, off, s) + off) * s;
                assert!((p - p.round()).abs() < 1e-3 && (p - (v + off) * s).abs() <= 0.521, "{v} {off} {s}: {p}");
            }
        }
    }
}
