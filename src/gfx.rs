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
}

impl Image {
    pub fn new(w: u32, h: u32, px: Vec<u8>) -> Self {
        Self { w, h, px, bmp: RefCell::new(None) }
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
    /// Equaliser bars animated by the compositor (DWM) — no CPU in our process.
    bars: Vec<SpriteVisual>,
    bar_brush: CompositionColorBrush,
    _target: DesktopWindowTarget,
    visuals: [SpriteVisual; 2], // glass, content
    fill_visual: ShapeVisual,
    fill: CompositionColorBrush,
    paths: [CompositionPathGeometry; 3], // glass clip, fill shape, content clip
    _surface: CompositionDrawingSurface,
    interop: ICompositionDrawingSurfaceInterop,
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
    xf: Cell<Matrix3x2>,
    base: Cell<Matrix3x2>,
    px: Cell<(u32, u32)>,
    /// Last outline key: skip rebuilding the composition path when nothing moved.
    shape_key: Cell<[f32; 11]>,
    /// DirectWrite layouts reused across frames (text rarely changes).
    layouts: RefCell<HashMap<(String, u32, i32, u8, bool, u32, u32), IDWriteTextLayout>>,
    /// Where the compositor bars should be this frame (set during drawing).
    pub bars_at: Cell<Option<([f32; 4], Rgba)>>,
    /// The Gaussian blur effect, made once and reused by every blurred transition.
    blur: RefCell<Option<ID2D1Effect>>,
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
            let bar_brush = compositor.CreateColorBrushWithColor(Color { A: 255, R: 255, G: 255, B: 255 })?;
            let mut bars = Vec::new();
            for (i, (period, lo, hi)) in [(0.62f32, 0.30f32, 1.0f32), (0.81, 0.45, 0.95), (0.55, 0.25, 0.85), (0.74, 0.4, 1.0), (0.68, 0.3, 0.8)].iter().enumerate() {
                let v = compositor.CreateSpriteVisual()?;
                v.SetBrush(&bar_brush)?;
                v.SetIsVisible(false)?;
                let a = compositor.CreateScalarKeyFrameAnimation()?;
                a.InsertKeyFrame(0.0, *lo)?;
                a.InsertKeyFrame(0.5, *hi)?;
                a.InsertKeyFrame(1.0, *lo)?;
                a.SetDuration(windows::Foundation::TimeSpan { Duration: (*period as f64 * 1e7) as i64 })?;
                a.SetDelayTime(windows::Foundation::TimeSpan { Duration: (i as i64) * 1_300_000 })?;
                a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                v.StartAnimation(&windows::core::HSTRING::from("Scale.Y"), &a)?;
                kids.InsertAtTop(&v)?;
                bars.push(v);
            }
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
                scene: Scene { _queue: queue, _compositor: compositor, bars, bar_brush, _target: target, visuals: [glass, content], fill_visual, fill, paths, _surface: surface, interop },
                brush,
                cap,
                formats: RefCell::new(HashMap::new()),
                ui_font,
                icon_font,
                alpha: Cell::new(1.0),
                xf: Cell::new(Matrix3x2::identity()),
                base: Cell::new(Matrix3x2::identity()),
                px: Cell::new((px_w, px_h)),
                shape_key: Cell::new([f32::NAN; 11]),
                layouts: RefCell::new(HashMap::new()),
                bars_at: Cell::new(None),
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
        let src: IGeometrySource2D = GeometrySource(outline.clone()).into();
        let path = CompositionPath::Create(&src)?;
        for p in &self.scene.paths {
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

    fn paint(&self, c: Rgba) -> &ID2D1SolidColorBrush {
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

    pub fn fill_geom(&self, g: &ID2D1PathGeometry, c: Rgba) {
        unsafe { self.dc().FillGeometry(g, self.paint(c), None) };
    }

    pub fn fill_gradient(&self, g: &ID2D1PathGeometry, from: Vector2, to: Vector2, stops: [(f32, Rgba); 3]) {
        let dc = self.dc();
        let rt: &ID2D1RenderTarget = &dc;
        let stops = stops.map(|(position, [r, g, b, a])| {
            D2D1_GRADIENT_STOP { position, color: D2D1_COLOR_F { r, g, b, a } }
        });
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

    /// Show/position the compositor-animated bars (DIP rect: x, centre y, height, opacity) or hide them.
    pub fn apply_bars(&self, scale: f32) {
        let want = self.bars_at.take();
        for (i, v) in self.scene.bars.iter().enumerate() {
            let _ = match want {
                Some(([x, cy, h, op], c)) => (|| -> Result<()> {
                    let (bw, bh) = (3.2 * scale, h * scale);
                    v.SetSize(WVec2 { X: bw, Y: bh })?;
                    v.SetCenterPoint(windows_numerics::Vector3 { X: bw / 2.0, Y: bh / 2.0, Z: 0.0 })?;
                    v.SetOffset(windows_numerics::Vector3 { X: (x + i as f32 * 6.0) * scale, Y: cy * scale - bh / 2.0, Z: 0.0 })?;
                    v.SetOpacity(op)?;
                    v.SetIsVisible(op > 0.01)?;
                    self.scene.bar_brush.SetColor(color(c))
                })(),
                None => v.SetIsVisible(false),
            };
        }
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
        if self.alpha.get() <= 0.002 {
            return;
        }
        let box_ = size * 2.0;
        if let Some(l) = self.layout(&glyph.to_string(), size, REGULAR, Align::Center, true, box_, box_) {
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

    /// Image cover-fit into a rounded rect.
    #[allow(clippy::too_many_arguments)]
    pub fn image(&self, img: &Image, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32) {
        let Some(bmp) = self.bitmap(img) else { return };
        let s = (w / img.w as f32).max(h / img.h as f32);
        let ox = x + (w - img.w as f32 * s) / 2.0;
        let oy = y + (h - img.h as f32 * s) / 2.0;
        unsafe {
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
