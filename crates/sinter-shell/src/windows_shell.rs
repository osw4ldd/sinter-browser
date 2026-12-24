//! Windows 11 front end with Safari's compact design.
//!
//! - Custom frame: the caption is removed (`WM_NCCALCSIZE`) so tabs and the smart
//!   search field live in the title bar; window controls are Safari-style
//!   "traffic lights" on the leading edge. Mica fills the toolbar and sidebar.
//! - Pages load on worker threads (DoH + HTTPS fetch, parse, style) and are posted
//!   back to the UI thread.
//! - Chrome geometry/hit testing and all browser state live in the
//!   platform-independent `chrome`, `browser` and `textfield` modules.
//!
//! One CSS px is one DIP.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

use sinter_render::{
    Color, ColorScheme, DisplayItem, DisplayList, FontFamily, FontSpec, Page, TextMeasurer,
};
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::{
    D2DERR_RECREATE_TARGET, ERROR_CLASS_ALREADY_EXISTS, HGLOBAL, HWND, LPARAM, LRESULT, POINT,
    RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LAYER_OPTIONS_NONE,
    D2D1_LAYER_PARAMETERS, D2D1_LINE_JOIN_ROUND, D2D1_OPACITY_MASK_CONTENT_GRAPHICS,
    D2D1_PRESENT_OPTIONS_IMMEDIATELY, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory,
    ID2D1HwndRenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::Graphics::Imaging::{IWICBitmap, IWICImagingFactory};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, TME_LEAVE, TRACKMOUSEEVENT, ToUnicode, TrackMouseEvent, VK_ADD,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_LCONTROL,
    VK_LEFT, VK_MENU, VK_NEXT, VK_NUMPAD0, VK_OEM_4, VK_OEM_6, VK_OEM_COMMA, VK_OEM_MINUS,
    VK_OEM_PLUS, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_SUBTRACT,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW, IDC_ARROW,
    IDC_HAND, IDC_IBEAM, IsZoomed, KillTimer, LoadCursorW, LoadIconW, MSG, NCCALCSIZE_PARAMS,
    PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXPADDEDBORDER, SM_CYSIZEFRAME,
    SPI_GETCLIENTAREAANIMATION, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCCREATE, WM_NCHITTEST,
    WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_VISIBLE,
};
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::browser::{self, Browser, LoadRequest};
use crate::chrome::{Chrome, FIELD_H, Hit, R, TOOLBAR_H};
use crate::media;
use crate::scroll::{self, SmoothScroll};
use crate::settings::{self, Settings};
use crate::site_icons;
use crate::tab_strip::{Place, Shown, TabStrip};
use crate::textfield::TextField;

mod media_ui;
use media_ui::{MediaUi, MediaView};
use sinter_net::Diagnostics;

const WM_APP_LOADED: u32 = WM_APP + 1;
const WM_APP_FETCHED: u32 = WM_APP + 2;
const WM_APP_IMAGE: u32 = WM_APP + 3;
const WM_APP_MEDIA: u32 = WM_APP + 4;
/// Concurrent image downloads per page.
const IMAGE_WORKERS: usize = 6;
const ANIMATION_TIMER: usize = 1;
/// Fires when the earliest script timer (`setTimeout`…) of any tab is due.
const JS_TIMER: usize = 2;
/// Drives smooth scrolling while an animation is in flight.
const SCROLL_TIMER: usize = 3;
/// Hides the transient status note.
const NOTE_TIMER: usize = 4;
/// Drives the tabs while they move.
const TAB_TIMER: usize = 6;
/// `WM_MOUSELEAVE` (winuser.h); not exported by the `windows` crate module we use.
const WM_MOUSELEAVE: u32 = 0x02A3;
const LINE_SCROLL: f32 = 40.0;
const CF_UNICODETEXT: u32 = 13;
const HTCLIENT: isize = 1;
const HTCAPTION: isize = 2;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;

const UI_FONT: &str = "Segoe UI Variable Text";
const DISPLAY_FONT: &str = "Segoe UI Variable Display";
const SERIF_FONT: &str = "Times New Roman";
const MONO_FONT: &str = "Consolas";
const ICON_FONT: &str = "Segoe Fluent Icons";
const ICON_SHIELD: &str = "\u{EA18}";
const ICON_RELOAD: &str = "\u{E72C}";
const ICON_STOP: &str = "\u{E711}";
/// Resource id of the application icon (see `build.rs`).
const ICON_RESOURCE: usize = 1;
const ICON_SETTINGS: &str = "\u{E713}";

/// Safari window-control colors (close, minimize, zoom). These are Safari's
/// identity colors and intentionally not theme-derived.
const LIGHTS: [D2D1_COLOR_F; 3] = [
    D2D1_COLOR_F {
        r: 1.0,
        g: 95.0 / 255.0,
        b: 87.0 / 255.0,
        a: 1.0,
    },
    D2D1_COLOR_F {
        r: 254.0 / 255.0,
        g: 188.0 / 255.0,
        b: 46.0 / 255.0,
        a: 1.0,
    },
    D2D1_COLOR_F {
        r: 40.0 / 255.0,
        g: 200.0 / 255.0,
        b: 64.0 / 255.0,
        a: 1.0,
    },
];
const POP_W: f32 = 340.0;
const POP_PAD: f32 = 16.0;
const POP_HEAD: f32 = 36.0;
const POP_ROW: f32 = 24.0;
const POP_NOTE: f32 = 20.0;

const LIGHT_GLYPH: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.55,
};

/// HTML's default light-scheme system colors for pages that did not opt into
/// `color-scheme` (web-platform defaults, not chrome colors).
const WEB_CANVAS: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
const WEB_CANVAS_TEXT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};
const WEB_LINK_TEXT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 238.0 / 255.0,
    a: 1.0,
};

// ---------------------------------------------------------------------------
// Theme & colors
// ---------------------------------------------------------------------------

/// Theme colors read from the user's settings. No hard-coded chrome palette.
#[derive(Debug, Clone, Copy)]
struct Theme {
    dark: bool,
    foreground: D2D1_COLOR_F,
    background: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
}

fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

impl Theme {
    fn load(appearance: settings::Appearance) -> Result<Self> {
        let s = UISettings::new()?;
        let mut foreground = s.GetColorValue(UIColorType::Foreground)?;
        let mut background = s.GetColorValue(UIColorType::Background)?;
        let is_light =
            |c: windows::UI::Color| u32::from(c.R) + u32::from(c.G) + u32::from(c.B) > 382;
        let dark = match appearance {
            settings::Appearance::System => is_light(foreground),
            settings::Appearance::Light => false,
            settings::Appearance::Dark => true,
        };
        // Windows' light and dark palettes are each other's foreground and background.
        if dark != is_light(foreground) {
            std::mem::swap(&mut foreground, &mut background);
        }
        Ok(Theme {
            dark,
            foreground: winrt_color(foreground),
            background: winrt_color(background),
            accent: winrt_color(s.GetColorValue(if dark {
                UIColorType::AccentLight2
            } else {
                UIColorType::Accent
            })?),
        })
    }

    fn secondary(&self) -> D2D1_COLOR_F {
        alpha(self.foreground, 0.6)
    }

    fn tertiary(&self) -> D2D1_COLOR_F {
        alpha(self.foreground, 0.28)
    }

    fn hairline(&self) -> D2D1_COLOR_F {
        alpha(self.foreground, if self.dark { 0.14 } else { 0.1 })
    }

    fn hover_fill(&self) -> D2D1_COLOR_F {
        alpha(self.foreground, 0.07)
    }

    /// Smart search field fill: lifted from the toolbar like Safari's field.
    fn field_fill(&self, focused: bool) -> D2D1_COLOR_F {
        match (self.dark, focused) {
            (true, false) => alpha(self.foreground, 0.09),
            (true, true) => alpha(self.foreground, 0.13),
            (false, false) => alpha(self.background, 0.72),
            (false, true) => self.background,
        }
    }

    fn inactive_tab_fill(&self) -> D2D1_COLOR_F {
        alpha(self.foreground, 0.04)
    }

    /// Fluent layer over Mica for pages that follow the OS scheme.
    fn layer(&self) -> D2D1_COLOR_F {
        if self.dark {
            alpha(self.foreground, 0.04)
        } else {
            alpha(self.background, 0.85)
        }
    }
}

fn winrt_color(c: windows::UI::Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.R) / 255.0,
        g: f32::from(c.G) / 255.0,
        b: f32::from(c.B) / 255.0,
        a: f32::from(c.A) / 255.0,
    }
}

/// How web content system colors resolve for the current page and OS theme.
#[derive(Debug, Clone, Copy)]
struct ContentColors {
    /// Used color scheme is dark (page opted in and the OS is dark).
    dark: bool,
    /// `None`: draw the themed layer (page follows the OS scheme).
    canvas: Option<D2D1_COLOR_F>,
    text: D2D1_COLOR_F,
    link: D2D1_COLOR_F,
}

impl ContentColors {
    fn for_page(page: Option<&Page>, t: &Theme) -> Self {
        let themed = ContentColors {
            dark: t.dark,
            canvas: None,
            text: t.foreground,
            link: t.accent,
        };
        let Some(page) = page else { return themed };
        let mut colors = match page.color_scheme() {
            ColorScheme::LightDark | ColorScheme::Dark => themed,
            ColorScheme::Normal => ContentColors {
                dark: false,
                canvas: Some(WEB_CANVAS),
                text: WEB_CANVAS_TEXT,
                link: WEB_LINK_TEXT,
            },
        };
        if let Some(bg) = page.canvas_background() {
            colors.canvas = Some(colors.resolve(bg, t));
        }
        colors
    }

    fn resolve(&self, c: Color, theme: &Theme) -> D2D1_COLOR_F {
        match c {
            Color::Rgba { r, g, b, a } => D2D1_COLOR_F {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: f32::from(a) / 255.0,
            },
            Color::Canvas => self.canvas.unwrap_or(theme.background),
            Color::CanvasText | Color::CurrentColor => self.text,
            Color::LinkText => self.link,
            Color::AccentColor => theme.accent,
            // The accent is dark in light mode and light in dark mode, so the
            // system background always contrasts with it.
            Color::AccentColorText => theme.background,
            Color::GrayText => alpha(self.text, 0.6),
            Color::ButtonFace => alpha(self.text, if self.dark { 0.08 } else { 0.05 }),
            Color::ButtonBorder => alpha(self.text, if self.dark { 0.16 } else { 0.12 }),
            Color::LightDark { light, dark } => {
                let [r, g, b, a] = if self.dark { dark } else { light };
                self.resolve(Color::Rgba { r, g, b, a }, theme)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

/// Generic family for `font` (named families fall back to their generic).
fn family_name(font: FontSpec) -> &'static str {
    match font.family {
        FontFamily::Named(id) => family_name(FontSpec {
            family: id.generic(),
            ..font
        }),
        FontFamily::Serif => SERIF_FONT,
        FontFamily::Monospace => MONO_FONT,
        FontFamily::SansSerif if font.size >= 20.0 => DISPLAY_FONT,
        FontFamily::SansSerif => UI_FONT,
    }
}

fn ui_font(size: f32, weight: u16) -> FontSpec {
    FontSpec {
        size,
        weight,
        italic: false,
        family: FontFamily::SansSerif,
    }
}

/// Family passed to [`Painter::text`] to use the page font in the spec.
const PAGE_FONT: &str = "";

#[derive(Clone, PartialEq, Eq, Hash)]
enum FamilyKey {
    Static(&'static str),
    Shared(Arc<str>),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct FormatKey {
    family: FamilyKey,
    weight: u16,
    italic: bool,
    size_bits: u32,
}

/// DirectWrite factory plus a text-format cache; also the engine's text measurer.
struct Fonts {
    dwrite: IDWriteFactory,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    web: crate::web_fonts::Registry,
    /// Widths of the words measured so far: a page repeats few words many times and is
    /// laid out again after every change.
    widths: RefCell<HashMap<WidthKey, HashMap<Box<str>, f32>>>,
}

/// Font size (bits), weight, italic and family.
type WidthKey = (u32, u16, bool, FontFamily);

/// Words kept per font; longer texts than [`MAX_WORD`] bytes are not kept.
const MAX_WORDS: usize = 50_000;
const MAX_WORD: usize = 64;

impl Fonts {
    fn new() -> Result<Self> {
        Ok(Fonts {
            // SAFETY: plain factory creation without preconditions.
            dwrite: unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? },
            formats: RefCell::default(),
            web: crate::web_fonts::Registry::default(),
            widths: RefCell::default(),
        })
    }

    /// Makes the web fonts of `page` available to its text.
    fn set_page_fonts(&self, page: &Page) {
        if self.web.set_page_fonts(&self.dwrite, &page.web_fonts()) {
            // Named families may mean other fonts now.
            (self.widths.borrow_mut()).retain(|k, _| !matches!(k.3, FontFamily::Named(_)));
        }
    }

    fn format(&self, family: &'static str, font: FontSpec) -> Result<IDWriteTextFormat> {
        self.format_with(
            FamilyKey::Static(family),
            || HSTRING::from(family),
            None,
            font,
        )
    }

    /// Text format for page text: the first available family of the spec's
    /// list (web font, then installed), else its generic family.
    fn page_format(&self, font: FontSpec) -> Result<IDWriteTextFormat> {
        if let FontFamily::Named(id) = font.family
            && let Some(r) = self.web.resolve(&self.dwrite, id, font.weight, font.italic)
        {
            return self.format_with(
                FamilyKey::Shared(r.key.clone()),
                || r.name.clone(),
                r.collection.as_ref(),
                font,
            );
        }
        self.format(family_name(font), font)
    }

    fn format_with(
        &self,
        family: FamilyKey,
        name: impl FnOnce() -> HSTRING,
        collection: Option<&IDWriteFontCollection>,
        font: FontSpec,
    ) -> Result<IDWriteTextFormat> {
        let key = FormatKey {
            family,
            weight: font.weight,
            italic: font.italic,
            size_bits: font.size.to_bits(),
        };
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        // SAFETY: plain COM factory calls with valid, owned arguments.
        let format = unsafe {
            let f = self.dwrite.CreateTextFormat(
                &name(),
                collection,
                DWRITE_FONT_WEIGHT(i32::from(font.weight)),
                if font.italic {
                    DWRITE_FONT_STYLE_ITALIC
                } else {
                    DWRITE_FONT_STYLE_NORMAL
                },
                DWRITE_FONT_STRETCH_NORMAL,
                font.size,
                w!("en-us"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f
        };
        self.formats.borrow_mut().insert(key, format.clone());
        Ok(format)
    }

    /// Truncates `s` with an ellipsis to fit `max_w`.
    fn fit(&self, s: &str, font: FontSpec, max_w: f32) -> String {
        if self.measure(s, font) <= max_w {
            return s.to_owned();
        }
        let mut chars: Vec<char> = s.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>() + "…";
            if self.measure(&candidate, font) <= max_w {
                return candidate;
            }
        }
        String::new()
    }
}

impl TextMeasurer for Fonts {
    fn measure(&self, text: &str, font: FontSpec) -> f32 {
        if text.len() > MAX_WORD {
            return self.measure_now(text, font);
        }
        let key = (font.size.to_bits(), font.weight, font.italic, font.family);
        if let Some(w) = (self.widths.borrow().get(&key)).and_then(|words| words.get(text)) {
            return *w;
        }
        let w = self.measure_now(text, font);
        let mut widths = self.widths.borrow_mut();
        let words = widths.entry(key).or_default();
        if words.len() >= MAX_WORDS {
            words.clear();
        }
        words.insert(text.into(), w);
        w
    }
}

impl Fonts {
    /// Advance width of `text` from DirectWrite.
    fn measure_now(&self, text: &str, font: FontSpec) -> f32 {
        let fallback = || sinter_render::ApproxMeasurer.measure(text, font);
        let Ok(format) = self.page_format(font) else {
            return fallback();
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: `format` is a live COM object; `wide` outlives the call; `metrics`
        // is a valid out-pointer for the duration of GetMetrics.
        unsafe {
            let Ok(layout) = self
                .dwrite
                .CreateTextLayout(&wide, &format, f32::MAX, f32::MAX)
            else {
                return fallback();
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            match layout.GetMetrics(&mut metrics) {
                Ok(()) => metrics.widthIncludingTrailingWhitespace,
                Err(_) => fallback(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

/// Result posted from a load worker to the UI thread.
struct LoadedMsg {
    id: u64,
    location: String,
    page: Page,
    diag: Option<Diagnostics>,
    scripts: sinter_js::PageScripts,
}

/// An image or web font, posted from a worker to the UI thread.
struct ImageMsg {
    page_id: u64,
    what: Resource,
}

/// Result of a script `fetch()`, posted from a worker to the UI thread.
struct FetchedMsg {
    page_id: u64,
    id: u32,
    result: std::result::Result<sinter_js::FetchResponse, String>,
}

/// Posts a boxed message to the UI thread; reclaims it if posting fails.
fn post_boxed<T>(hwnd: isize, msg_id: u32, msg: T) {
    let msg = Box::into_raw(Box::new(msg));
    // SAFETY: posting to a window handle is thread-safe; ownership of `msg`
    // transfers to the UI thread, or is reclaimed here if posting fails.
    unsafe {
        if PostMessageW(
            Some(HWND(hwnd as *mut c_void)),
            msg_id,
            WPARAM(0),
            LPARAM(msg as isize),
        )
        .is_err()
        {
            drop(Box::from_raw(msg));
        }
    }
}

struct App {
    hwnd: HWND,
    browser: Browser,
    field: TextField,
    field_focused: bool,
    sidebar: bool,
    /// Shield popover (connection report) is open.
    popover: bool,
    hover: Hit,
    hover_link: Option<String>,
    tracking_mouse: bool,
    window_active: bool,
    reduce_motion: bool,
    tab_strip: TabStrip,
    animation_tick: u32,
    d2d: ID2D1Factory,
    stroke: ID2D1StrokeStyle,
    fonts: Rc<Fonts>,
    target: Option<ID2D1HwndRenderTarget>,
    theme: Theme,
    /// Display list of the active tab, cached per content width.
    cache: Option<(f32, DisplayList)>,
    /// Direct2D bitmaps of decoded images, keyed by the decoded image's address
    /// (owned by the render target; dropped with it).
    bitmaps: BitmapCache,
    /// Direct2D bitmaps of the canvases in view, dropped with the render target too.
    canvas_bitmaps: CanvasBitmaps,
    /// Video and audio players of all tabs.
    players: media::Players,
    media: MediaUi,
    /// Content viewport height in CSS pixels (DIPs divided by zoom).
    viewport_h: f32,
    /// Text field on the page that receives typing (active tab).
    form_focus: Option<sinter_render::NodeId>,
    /// The focused field was edited since it took focus (`change` on blur).
    form_dirty: bool,
    /// How long restyling after the last batch of timers took.
    js_update: std::time::Duration,
    /// Page element under the pointer (`:hover`) and being pressed (`:active`).
    page_hover: Option<sinter_render::NodeId>,
    page_pressed: Option<sinter_render::NodeId>,
    /// Scroll positions of `overflow: auto | scroll` boxes (active tab).
    element_scroll: HashMap<sinter_render::NodeId, f32>,
    /// Page text of the cached display list (`cache_gen` it was built for).
    text_index: Option<(u64, sinter_render::text_index::TextIndex)>,
    cache_gen: u64,
    /// Selected page text as (anchor, focus) offsets into the text index.
    selection: Option<(usize, usize)>,
    /// The left button is down after starting a selection in the content.
    selecting: bool,
    /// The address field is the find-on-page field (Ctrl+F).
    find_mode: bool,
    find_matches: Vec<std::ops::Range<usize>>,
    find_current: usize,
    /// Smooth scroll in flight for (tab index, page id).
    smooth: Option<(usize, u64, SmoothScroll)>,
    settings: Settings,
    /// Where settings are saved (`None`: not persisted).
    settings_path: Option<std::path::PathBuf>,
    /// Options this run overrides from the command line (settings page note).
    overrides: String,
    /// Transient message shown in the status overlay (e.g. "Added to Favorites").
    note: Option<String>,
}

/// Character `vk` types with the current Shift/AltGr state but without Ctrl.
fn typed_char(vk: u16) -> Option<char> {
    let mut state = [0u8; 256];
    // SAFETY: `state` is the 256-byte buffer GetKeyboardState requires.
    unsafe { GetKeyboardState(&mut state) }.ok()?;
    // Drop Ctrl unless AltGr (reported as Ctrl+Alt) is down.
    if state[usize::from(VK_MENU.0)] & 0x80 == 0 {
        state[usize::from(VK_CONTROL.0)] = 0;
        state[usize::from(VK_LCONTROL.0)] = 0;
        state[usize::from(VK_RCONTROL.0)] = 0;
    }
    let mut buf = [0u16; 4];
    // SAFETY: both buffers are locals of the required sizes; flag 0x4 leaves the
    // keyboard's dead-key state untouched (Windows 10 1607+).
    let n = unsafe { ToUnicode(u32::from(vk), 0, Some(&state), &mut buf, 0x4) };
    (n == 1)
        .then(|| char::from_u32(u32::from(buf[0])))
        .flatten()
}

fn reduce_motion_enabled() -> bool {
    let mut enabled = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a BOOL to the provided pointer.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && !enabled.as_bool()
}

/// Puts `text` on the clipboard as Unicode text.
fn set_clipboard_text(hwnd: HWND, text: &str) {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: standard clipboard protocol. The global block is sized for
    // `wide`, written only while locked, and owned by the clipboard once
    // SetClipboardData succeeds (freed here otherwise).
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let ptr = GlobalLock(mem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(mem);
                if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_err() {
                    let _ = GlobalFree(Some(mem));
                }
            } else {
                let _ = GlobalFree(Some(mem));
            }
        }
        let _ = CloseClipboard();
    }
}

fn clipboard_text(hwnd: HWND) -> Option<String> {
    // SAFETY: standard clipboard protocol; the global memory is only read while
    // locked and the clipboard is always closed again.
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let text = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let mem = HGLOBAL(handle.0);
            let ptr = GlobalLock(mem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(mem);
            Some(s)
        })();
        let _ = CloseClipboard();
        text
    }
}

impl App {
    fn invalidate(&self) {
        // SAFETY: `hwnd` is our live window.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn scale(&self) -> f32 {
        // SAFETY: `hwnd` is our live window.
        (unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0).max(1.0)
    }

    /// Client size in DIPs.
    fn client_size(&self) -> (f32, f32) {
        let mut rc = RECT::default();
        // SAFETY: `hwnd` is live; `rc` is a valid out-pointer.
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        let s = self.scale();
        (rc.right as f32 / s, rc.bottom as f32 / s)
    }

    fn chrome(&self) -> Chrome {
        let (w, h) = self.client_size();
        Chrome::compute(
            w,
            h,
            self.browser.tabs.len(),
            self.browser.active,
            self.sidebar,
            self.field_focused,
        )
    }

    // --- loading -----------------------------------------------------------

    fn start_load(&mut self, req: LoadRequest) {
        let hwnd = self.hwnd.0 as isize;
        // Pages generated from settings are built here, on the UI thread.
        let internal = match req.url.as_str() {
            settings::START_PAGE | settings::START_CUSTOMIZE => {
                // A new seed per visit: the random wallpaper changes each time.
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as u64 / 1000);
                Some(self.settings.start_page(
                    req.url == settings::START_CUSTOMIZE,
                    seed,
                    self.icons_dir().as_deref(),
                ))
            }
            settings::SETTINGS_PAGE => Some(self.settings.settings_page(&self.overrides)),
            _ => None,
        };
        if let Some(html) = internal {
            post_boxed(
                hwnd,
                WM_APP_LOADED,
                LoadedMsg {
                    id: req.id,
                    location: req.url,
                    page: sinter_render::Page::new(&html),
                    diag: None,
                    scripts: sinter_js::PageScripts::default(),
                },
            );
            return;
        }
        std::thread::spawn(move || {
            let loaded = crate::loader::load(&req.url, req.post.as_ref());
            post_boxed(
                hwnd,
                WM_APP_LOADED,
                LoadedMsg {
                    id: req.id,
                    location: loaded.location,
                    page: loaded.page,
                    diag: loaded.diag,
                    scripts: loaded.scripts,
                },
            );
        });
        if !self.reduce_motion {
            // SAFETY: `hwnd` is live; the timer only triggers repaints.
            unsafe { SetTimer(Some(self.hwnd), ANIMATION_TIMER, 16, None) };
        }
        self.invalidate();
    }

    fn on_loaded(&mut self, msg: LoadedMsg) {
        if let Some(i) = self
            .browser
            .finish(msg.id, msg.location, msg.page, msg.diag)
        {
            let url = self.browser.tabs[i].url().to_string();
            self.sync_players();
            if i == self.browser.active {
                self.reset_media_ui();
            }
            if let Some(page) = self.browser.tabs[i].page.as_mut() {
                page.set_base_url(&url);
            }
            if i == self.browser.active {
                self.cache = None;
                self.update_title();
            }
            // Scripts run here, on the UI thread, like WebKit's main-thread JS.
            let c = self.chrome().content;
            let z = if i == self.browser.active {
                self.browser.zoom()
            } else {
                1.0
            };
            // Scripts start with this layout and may ask for newer ones.
            let layout = (i == self.browser.active).then(|| {
                let list = self.display_list(c.w / z, c.h / z);
                (list.boxes.clone(), list.height)
            });
            let fx = self.browser.tabs[i].start_scripts(
                &msg.scripts,
                crate::loader::user_agent(),
                (c.w / z, c.h / z),
                layout,
                Some(browser::Measurer(self.fonts.clone())),
            );
            self.apply_js(i, fx);
            self.save_site_icon(i);
        }
        if !self.browser.tabs.iter().any(|t| t.is_loading()) {
            // SAFETY: `hwnd` is live; killing a missing timer is harmless.
            let _ = unsafe { KillTimer(Some(self.hwnd), ANIMATION_TIMER) };
        }
        self.invalidate();
    }

    /// Applies what a script entry asked for: repaint, navigation, fetches, timers.
    fn apply_js(&mut self, tab: usize, fx: browser::JsEffects) {
        if fx.changed && tab == self.browser.active {
            self.cache = None;
            self.update_title();
            self.invalidate();
        }
        if tab == self.browser.active
            && let Some((_, list)) = &self.cache
        {
            let view = sinter_render::View {
                scroll_y: self.browser.tabs[tab].scroll_y,
                height: self.viewport_h,
                scrolls: Some(&self.element_scroll),
            };
            if !fx.canvases.is_empty() && list.shows_canvas(&fx.canvases, &view) {
                self.invalidate();
            }
        }
        let page_id = self.browser.tabs[tab].page_id;
        if !fx.media.is_empty() {
            self.sync_players();
        }
        for cmd in fx.media {
            if matches!(cmd.op, sinter_js::MediaOp::Unload)
                && let Some(page) = self.browser.tabs[tab].page.as_mut()
                && page.set_video_size(cmd.node, None)
                && tab == self.browser.active
            {
                self.cache = None;
                self.invalidate();
            }
            let hwnd = self.hwnd.0 as isize;
            let url = self.browser.tabs[tab].url();
            self.players.command(page_id, url, cmd, move |msg| {
                post_boxed(hwnd, WM_APP_MEDIA, msg);
            });
        }
        for req in fx.fetches {
            let hwnd = self.hwnd.0 as isize;
            std::thread::spawn(move || {
                let result = crate::loader::script_fetch(&req);
                post_boxed(
                    hwnd,
                    WM_APP_FETCHED,
                    FetchedMsg {
                        page_id,
                        id: req.id,
                        result,
                    },
                );
            });
        }
        // Typing into the address field goes on there.
        if let Some(focus) = fx.focus
            && tab == self.browser.active
            && !self.field_focused
        {
            let page = self.browser.tabs[tab].page.as_ref();
            let field = focus.filter(|&n| {
                page.is_some_and(|p| sinter_render::forms::is_text_input(p.document(), n))
            });
            if field != self.form_focus {
                self.form_focus = field;
                self.form_dirty = false;
                self.update_interaction();
                self.invalidate();
            }
        }
        if let Some(y) = fx.scroll {
            if tab == self.browser.active {
                self.smooth = None;
            }
            self.browser.tabs[tab].scroll_y = y.max(0.0);
            self.invalidate();
        }
        if !fx.history.is_empty() {
            let moves = self.browser.script_history(tab, fx.history);
            if tab == self.browser.active {
                self.invalidate(); // the address bar shows the new URL
            }
            for delta in moves {
                self.go(tab, delta);
            }
        }
        if let Some(url) = fx.navigate {
            let req = self.browser.navigate_tab(tab, url);
            self.start_load(req);
        } else {
            self.request_images(tab, fx.images);
        }
        self.arm_js_timer();
    }

    /// Starts downloading the images and fonts the tab's document references but has not
    /// requested, and the images its scripts want.
    fn request_images(&mut self, tab: usize, for_scripts: Vec<sinter_js::ImageRequest>) {
        let tab = &mut self.browser.tabs[tab];
        let origin = tab.image_origin();
        let Some(page) = tab.page.as_mut() else {
            return;
        };
        let mut wanted = wanted_resources(page, for_scripts);
        // Both the page and a script may want the same image; the answer is for both.
        wanted.retain(|w| match w {
            Wanted::Image(i) => tab.loading_images.insert(i.key.clone()),
            _ => true,
        });
        let (page_id, hwnd) = (tab.page_id, self.hwnd.0 as isize);
        fetch_resources(wanted, &origin, move |what| {
            post_boxed(hwnd, WM_APP_IMAGE, ImageMsg { page_id, what });
        });
    }

    fn on_image(&mut self, msg: ImageMsg) {
        let Some(i) = self
            .browser
            .tabs
            .iter()
            .position(|t| t.page_id == msg.page_id)
        else {
            return;
        };
        let tab = &mut self.browser.tabs[i];
        let (changed, scripts) = match msg.what {
            Resource::Font(url, font) => {
                let changed = (tab.page.as_mut()).is_some_and(|p| p.set_font(&url, font));
                (changed, false)
            }
            Resource::Image(key, image) => (tab.finish_image(&key, image), tab.realm.is_some()),
        };
        if changed && i == self.browser.active {
            // Relayout happens at the next paint; WM_PAINT coalesces bursts.
            self.cache = None;
            self.invalidate();
        }
        if scripts {
            let fx = self.browser.tabs[i].js_effects();
            self.apply_js(i, fx);
        }
    }

    /// Matches the players to the open pages and the active tab.
    fn sync_players(&mut self) {
        let tabs = &self.browser.tabs;
        self.players
            .retain_pages(|id| tabs.iter().any(|t| t.page_id == id));
        if let Some(tab) = tabs.get(self.browser.active) {
            self.players.show_page(tab.page_id);
        }
    }

    fn on_media(&mut self, msg: media::MediaMsg) {
        let (node, load) = (msg.node, msg.load);
        let page_id = msg.page_id;
        let Some(tab) = self.browser.tabs.iter().position(|t| t.page_id == page_id) else {
            return;
        };
        let Some(reaction) = self.players.event(msg) else {
            return;
        };
        let shown = tab == self.browser.active;
        if let Some(page) = self.browser.tabs[tab].page.as_mut()
            && reaction.size.is_some()
            && page.set_video_size(node, reaction.size)
            && shown
        {
            self.cache = None;
            self.invalidate();
        }
        if reaction.repaint {
            if let Some(frame) = self.players.shown(page_id, node) {
                self.browser.tabs[tab].set_video_frame(node, load, frame.image.0);
            }
            if shown {
                self.invalidate();
            }
        }
        if let Some(ev) = reaction.script {
            self.browser.tabs[tab].media_event(node, load, ev);
            let fx = self.browser.tabs[tab].js_effects();
            self.apply_js(tab, fx);
            // Controls show the new time or state.
            if shown && self.media_view(node).controls.is_some_and(|c| c.visible) {
                self.invalidate();
            }
        }
        self.sync_media_ui();
    }

    /// Direct2D bitmap for a decoded image, created on first use.
    fn bitmap(
        bitmaps: &BitmapCache,
        target: &ID2D1RenderTarget,
        image: &Arc<sinter_render::DecodedImage>,
    ) -> Result<ID2D1Bitmap> {
        let key = Arc::as_ptr(image) as usize;
        let mut cache = bitmaps.borrow_mut();
        if let Some((weak, bmp)) = cache.get(&key)
            && weak.strong_count() > 0
        {
            return Ok(bmp.clone());
        }
        cache.retain(|_, (weak, _)| weak.strong_count() > 0);
        let bmp = create_bitmap(target, (image.width, image.height), &image.pixels)?;
        cache.insert(key, (Arc::downgrade(image), bmp.clone()));
        Ok(bmp)
    }

    /// Schedules `JS_TIMER` for the earliest script timer across tabs.
    fn arm_js_timer(&self) {
        let next = self
            .browser
            .tabs
            .iter()
            .filter_map(browser::Tab::next_timer)
            .min();
        match next {
            Some(due) => {
                let ms = due.saturating_duration_since(Instant::now()).as_millis();
                let ms = u32::try_from(ms).unwrap_or(u32::MAX).max(1);
                // SAFETY: `hwnd` is live; re-arming replaces the previous interval.
                unsafe { SetTimer(Some(self.hwnd), JS_TIMER, ms, None) };
            }
            None => {
                // SAFETY: `hwnd` is live; killing a missing timer is harmless.
                let _ = unsafe { KillTimer(Some(self.hwnd), JS_TIMER) };
            }
        }
    }

    fn on_js_timer(&mut self) {
        let now = Instant::now();
        for i in 0..self.browser.tabs.len() {
            if self.browser.tabs[i].next_timer().is_some_and(|t| t <= now) {
                self.browser.tabs[i].run_timers(browser::timer_slice(self.js_update));
                let start = Instant::now();
                let fx = self.browser.tabs[i].js_effects();
                self.apply_js(i, fx);
                self.js_update = start.elapsed();
            }
        }
        self.arm_js_timer();
    }

    fn on_fetched(&mut self, msg: FetchedMsg) {
        let Some(i) = self
            .browser
            .tabs
            .iter()
            .position(|t| t.page_id == msg.page_id)
        else {
            return;
        };
        self.browser.tabs[i].finish_fetch(msg.id, msg.result);
        let fx = self.browser.tabs[i].js_effects();
        self.apply_js(i, fx);
    }

    fn update_title(&self) {
        let title = format!("{} — Sinter", self.browser.tab().display_title());
        // SAFETY: `hwnd` is live; the HSTRING outlives the call.
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(title.as_str())) };
    }

    // --- actions -----------------------------------------------------------

    fn navigate(&mut self, url: String) {
        // Settings links act in place and reload the built-in page that sent them.
        if url.starts_with("sinter://settings/") {
            let appearance = self.settings.appearance;
            if self.settings.apply(&url) == settings::Action::Changed {
                self.save_settings();
                if self.settings.appearance != appearance {
                    self.load_theme();
                }
                self.reload();
            }
            return;
        }
        let req = self.browser.navigate(url);
        self.begin_load(req);
    }

    /// Starts a navigation of the active tab, dropping page-level UI state.
    fn begin_load(&mut self, req: LoadRequest) {
        self.field_focused = false;
        self.form_focus = None;
        self.page_hover = None;
        self.page_pressed = None;
        self.element_scroll.clear();
        self.selection = None;
        self.find_mode = false;
        self.find_matches.clear();
        self.start_load(req);
    }

    fn focus_field(&mut self) {
        let url = self.browser.tab().url();
        self.field
            .set(if url == browser::START_URL { "" } else { url });
        self.field_focused = true;
        self.form_focus = None;
        self.update_interaction();
        self.invalidate();
    }

    fn blur_field(&mut self) {
        if self.field_focused {
            self.field_focused = false;
            self.invalidate();
        }
        if self.find_mode {
            self.find_mode = false;
            self.find_matches.clear();
            self.invalidate();
        }
    }

    // -----------------------------------------------------------------------
    // Text selection, copy and find on page
    // -----------------------------------------------------------------------

    fn ensure_text_index(&mut self, list: &DisplayList) {
        if self
            .text_index
            .as_ref()
            .is_none_or(|(g, _)| *g != self.cache_gen)
        {
            self.text_index = Some((
                self.cache_gen,
                sinter_render::text_index::TextIndex::new(list),
            ));
        }
    }

    fn index(&self) -> Option<&sinter_render::text_index::TextIndex> {
        self.text_index.as_ref().map(|(_, i)| i)
    }

    /// Window point → page point (CSS px).
    fn page_point(&self, chrome: &Chrome, x: f32, y: f32) -> (f32, f32) {
        let c = chrome.content;
        let z = self.browser.zoom();
        ((x - c.x) / z, (y - c.y) / z + self.browser.tab().scroll_y)
    }

    fn begin_selection(&mut self, chrome: &Chrome, x: f32, y: f32) {
        let (px, py) = self.page_point(chrome, x, y);
        let at = self.index().and_then(|i| i.hit(px, py, &*self.fonts));
        self.selection = at.map(|a| (a, a));
        self.selecting = at.is_some();
        self.invalidate();
    }

    fn extend_selection(&mut self, x: f32, y: f32) {
        let chrome = self.chrome();
        let (px, py) = self.page_point(&chrome, x, y);
        if let (Some((anchor, _)), Some(at)) = (
            self.selection,
            self.index().and_then(|i| i.hit(px, py, &*self.fonts)),
        ) && self.selection != Some((anchor, at))
        {
            self.selection = Some((anchor, at));
            self.invalidate();
        }
    }

    fn end_selection(&mut self) {
        self.selecting = false;
        if let Some((a, f)) = self.selection
            && a == f
        {
            self.selection = None;
            self.invalidate();
        }
    }

    fn selected_range(&self) -> Option<std::ops::Range<usize>> {
        let (a, f) = self.selection?;
        (a != f).then(|| a.min(f)..a.max(f))
    }

    fn copy_selection(&mut self) {
        if let (Some(range), Some(index)) = (self.selected_range(), self.index()) {
            let text = index.slice(range).replace('\n', "\r\n");
            set_clipboard_text(self.hwnd, &text);
            self.show_note("Copied".to_owned());
        }
    }

    fn select_all_text(&mut self) {
        if let Some(n) = self.index().map(|i| i.len()).filter(|n| *n > 0) {
            self.selection = Some((0, n));
            self.invalidate();
        }
    }

    fn start_find(&mut self) {
        self.find_mode = true;
        self.form_focus = None;
        self.update_interaction();
        self.field_focused = true;
        self.field.select_all();
        self.invalidate();
    }

    /// Recomputes matches for the find field's text and shows the first one.
    fn update_find(&mut self) {
        let query = self.field.text().to_owned();
        self.find_matches = self.index().map(|i| i.find(&query)).unwrap_or_default();
        self.find_current = 0;
        self.show_find_result();
    }

    fn find_step(&mut self, forward: bool) {
        let n = self.find_matches.len();
        if n == 0 {
            return;
        }
        self.find_current = if forward {
            (self.find_current + 1) % n
        } else {
            (self.find_current + n - 1) % n
        };
        self.show_find_result();
    }

    fn show_find_result(&mut self) {
        let n = self.find_matches.len();
        if self.field.text().is_empty() {
            self.invalidate();
            return;
        }
        if n == 0 {
            self.show_note("No matches".to_owned());
            return;
        }
        let y = self
            .index()
            .and_then(|i| i.y_of(self.find_matches[self.find_current].start));
        if let Some(y) = y {
            let top = self.browser.tab().scroll_y;
            if y < top || y > top + self.viewport_h - 40.0 {
                self.scroll_by(y - top - self.viewport_h / 3.0, true);
            }
        }
        self.show_note(format!("{} of {n}", self.find_current + 1));
    }

    /// Selection and find highlights over the page (target already zoomed).
    fn paint_text_highlights(&self, p: &Painter<'_>, scroll_y: f32) {
        let Some(index) = self.index() else { return };
        let t = &self.theme;
        let fill = |range: std::ops::Range<usize>, color| {
            for r in index.rects(range, &*self.fonts) {
                p.fill(R::new(r.x, r.y - scroll_y, r.width, r.height), 2.0, color);
            }
        };
        if self.find_mode {
            for (k, m) in self.find_matches.iter().enumerate().take(2000) {
                let color = if k == self.find_current {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 0.6,
                        b: 0.0,
                        a: 0.55,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 0.85,
                        b: 0.0,
                        a: 0.4,
                    }
                };
                fill(m.clone(), color);
            }
        }
        if let Some(range) = self.selected_range() {
            fill(range, alpha(t.accent, 0.35));
        }
    }

    fn switched_tab(&mut self) {
        self.sync_players();
        self.reset_media_ui();
        self.form_focus = None;
        self.page_hover = None;
        self.page_pressed = None;
        self.update_interaction();
        self.element_scroll.clear();
        self.selection = None;
        self.find_mode = false;
        self.find_matches.clear();
        self.smooth = None;
        self.popover = false;
        self.cache = None;
        self.field_focused = false;
        self.update_title();
        self.invalidate();
    }

    fn new_tab(&mut self) {
        let req = self.browser.new_tab(browser::START_URL.to_owned());
        self.switched_tab();
        self.start_load(req);
        self.focus_field();
    }

    fn close_tab(&mut self, i: usize) {
        if self.browser.close_tab(i) {
            // SAFETY: `hwnd` is live.
            let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        } else {
            self.switched_tab();
        }
    }

    fn back(&mut self) {
        self.go(self.browser.active, -1);
    }

    fn forward(&mut self) {
        self.go(self.browser.active, 1);
    }

    /// Moves tab `tab` through its history: a load, or a same-document traversal.
    fn go(&mut self, tab: usize, delta: i32) {
        match self.browser.go(tab, delta) {
            Some(browser::Traversal::Load(req)) if tab == self.browser.active => {
                self.begin_load(req);
            }
            Some(browser::Traversal::Load(req)) => self.start_load(req),
            Some(browser::Traversal::SameDocument(fx)) => {
                if tab == self.browser.active {
                    self.cache = None;
                    self.smooth = None;
                    self.invalidate();
                }
                self.apply_js(tab, fx);
            }
            None => {}
        }
    }

    fn icons_dir(&self) -> Option<std::path::PathBuf> {
        self.settings_path
            .as_deref()
            .and_then(settings::Settings::icons_dir)
    }

    /// Saves the logo of the page in `tab` when its site is a favorite without one.
    fn save_site_icon(&self, tab: usize) {
        let tab = &self.browser.tabs[tab];
        if let Some(dir) = self.icons_dir()
            && let Some(page) = tab.page.as_ref()
            && let Some(path) = site_icons::missing(tab.url(), &self.settings.favorites, &dir)
        {
            let candidates = site_icons::candidates(page.document(), tab.url());
            std::thread::spawn(move || site_icons::download(&candidates, &path));
        }
    }

    fn save_settings(&self) {
        if let Some(dir) = self.icons_dir() {
            site_icons::prune(&self.settings.favorites, &dir);
        }
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            eprintln!("[settings] could not save {}: {e}", path.display());
        }
    }

    /// Ctrl+D: adds the page to the start page's favorites, or removes it.
    fn toggle_favorite(&mut self) {
        let tab = self.browser.tab();
        let (url, title) = (tab.url().to_owned(), tab.display_title());
        if !url.starts_with("http") {
            self.show_note("Only web pages can be favorites".into());
            return;
        }
        let added = self.settings.toggle_favorite(&url, &title);
        self.save_settings();
        if added {
            self.save_site_icon(self.browser.active);
        }
        self.show_note(if added {
            format!("Added “{title}” to Favorites")
        } else {
            format!("Removed “{title}” from Favorites")
        });
    }

    /// Fires a DOM event for a user interaction and applies its script effects;
    /// `false` when a listener prevented the default action.
    fn fire_page_event(
        &mut self,
        tab: usize,
        target: sinter_render::NodeId,
        ty: &str,
        cancelable: bool,
    ) -> bool {
        let proceed = self.browser.tabs[tab].fire(target, ty, cancelable);
        let fx = self.browser.tabs[tab].js_effects();
        self.apply_js(tab, fx);
        proceed
    }

    /// Moves page focus to `field` (`blur`/`change` on the old one, then `focus`).
    fn focus_form_field(&mut self, tab: usize, field: sinter_render::NodeId) {
        if self.form_focus == Some(field) {
            return;
        }
        self.blur_form_field(tab);
        self.form_focus = Some(field);
        self.form_dirty = false;
        self.update_interaction();
        self.fire_page_event(tab, field, "focus", false);
    }

    /// Takes focus off the page field: `change` if it was edited, then `blur`.
    fn blur_form_field(&mut self, tab: usize) {
        if let Some(field) = self.form_focus.take() {
            if std::mem::take(&mut self.form_dirty) {
                self.fire_page_event(tab, field, "change", false);
            }
            self.update_interaction();
            self.fire_page_event(tab, field, "blur", false);
            self.invalidate();
        }
    }

    /// A field's value changed through the user: restyle, then `input`.
    fn form_input(&mut self, tab: usize, field: sinter_render::NodeId) {
        self.form_dirty = true;
        self.page_edited(tab);
        self.fire_page_event(tab, field, "input", false);
    }

    /// Fires `submit` at `submitter`'s form and then sends it (`to` is a
    /// `Navigate` or `Post` activation) unless a listener cancels it.
    fn submit_form(
        &mut self,
        tab: usize,
        submitter: sinter_render::NodeId,
        to: sinter_render::forms::Activation,
    ) {
        let form = self.browser.tabs[tab]
            .page
            .as_ref()
            .and_then(|p| sinter_render::forms::form_of(p.document(), submitter));
        if let Some(form) = form {
            if std::mem::take(&mut self.form_dirty)
                && let Some(field) = self.form_focus
            {
                self.fire_page_event(tab, field, "change", false);
            }
            if !self.fire_page_event(tab, form, "submit", true) {
                return;
            }
        }
        match to {
            sinter_render::forms::Activation::Navigate(url) => self.navigate(url),
            sinter_render::forms::Activation::Post(post) => {
                let origin = sinter_net::Url::parse(self.browser.tabs[tab].url())
                    .map(|u| u.origin().ascii_serialization())
                    .unwrap_or_else(|_| "null".to_owned());
                let req = self
                    .browser
                    .submit_tab(tab, browser::Submission { post, origin });
                self.begin_load(req);
            }
            _ => {}
        }
    }

    /// Runs a click's default action on form controls; `true` when handled.
    fn form_click(&mut self, tab: usize, target: sinter_render::NodeId) -> bool {
        use sinter_render::forms::{Activation, activate};
        let url = self.browser.tabs[tab].url().to_owned();
        let Some(page) = self.browser.tabs[tab].page.as_mut() else {
            return false;
        };
        match activate(page.document_mut(), target, &url) {
            Activation::None => {
                self.blur_form_field(tab);
                false
            }
            Activation::Focus(field) => {
                self.focus_form_field(tab, field);
                self.field_focused = false;
                self.invalidate();
                true
            }
            Activation::Toggled(control) => {
                self.blur_form_field(tab);
                self.form_input(tab, control);
                self.form_dirty = false;
                self.fire_page_event(tab, control, "change", false);
                true
            }
            Activation::Choose(select) => {
                self.blur_form_field(tab);
                self.choose_option(tab, select);
                true
            }
            to @ (Activation::Navigate(_) | Activation::Post(_)) => {
                self.submit_form(tab, target, to);
                true
            }
            Activation::Unsupported(why) => {
                self.show_note(why.to_owned());
                true
            }
        }
    }

    /// Re-resolves styles after a form edit and repaints.
    fn page_edited(&mut self, tab: usize) {
        if let Some(page) = self.browser.tabs[tab].page.as_mut() {
            page.refresh();
        }
        if tab == self.browser.active {
            self.cache = None;
            self.invalidate();
        }
    }

    /// Shows a `<select>`'s options as a native menu at the pointer.
    fn choose_option(&mut self, tab: usize, select: sinter_render::NodeId) {
        let Some(page) = self.browser.tabs[tab].page.as_ref() else {
            return;
        };
        let options = sinter_render::forms::options(page.document(), select);
        if options.is_empty() {
            return;
        }
        let doc = page.document();
        use windows::Win32::UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_STRING,
            TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu,
        };
        // SAFETY: the menu is created, shown modally and destroyed here; the
        // label buffers outlive the AppendMenuW calls that copy them.
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (k, (o, label)) in options.iter().enumerate().take(500) {
                let wide: Vec<u16> = label.encode_utf16().chain([0]).collect();
                let flags = if doc.attr(*o, "selected").is_some() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let _ = AppendMenuW(menu, flags, k + 1, windows::core::PCWSTR(wide.as_ptr()));
            }
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                None,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            cmd.0 as usize
        };
        if let Some(option) = chosen
            .checked_sub(1)
            .and_then(|k| options.get(k))
            .map(|o| o.0)
            && let Some(page) = self.browser.tabs[tab].page.as_mut()
        {
            sinter_render::forms::choose(page.document_mut(), select, option);
            self.form_input(tab, select);
            self.form_dirty = false;
            self.fire_page_event(tab, select, "change", false);
        }
    }

    /// Typing into the focused page field; `true` when the key was used.
    fn form_key(&mut self, vk: u16) -> bool {
        let Some(field) = self.form_focus else {
            return false;
        };
        let i = self.browser.active;
        let url = self.browser.tab().url().to_owned();
        let Some(page) = self.browser.tabs[i].page.as_mut() else {
            return false;
        };
        let is_textarea = page.document().local_name(field) == Some("textarea");
        match vk {
            k if k == VK_BACK.0 => {
                sinter_render::forms::backspace(page.document_mut(), field);
                self.form_input(i, field);
            }
            k if k == VK_RETURN.0 && is_textarea => {
                sinter_render::forms::type_text(page.document_mut(), field, "\n");
                self.form_input(i, field);
            }
            k if k == VK_RETURN.0 => {
                let to = sinter_render::forms::submit(page.document(), field, &url);
                match to {
                    sinter_render::forms::Activation::Navigate(_)
                    | sinter_render::forms::Activation::Post(_) => self.submit_form(i, field, to),
                    sinter_render::forms::Activation::Unsupported(why) => {
                        self.show_note(why.to_owned());
                    }
                    _ => {}
                }
            }
            k if k == VK_ESCAPE.0 || k == VK_TAB.0 => self.blur_form_field(i),
            // Other keys are typed through WM_CHAR; keep them from scrolling.
            _ => {}
        }
        true
    }

    /// A character typed while a page field has focus.
    fn form_char(&mut self, c: char) {
        let Some(field) = self.form_focus else { return };
        let i = self.browser.active;
        if let Some(page) = self.browser.tabs[i].page.as_mut() {
            sinter_render::forms::type_text(page.document_mut(), field, &c.to_string());
        }
        self.form_input(i, field);
    }

    fn show_note(&mut self, text: String) {
        self.note = Some(text);
        // SAFETY: `hwnd` is live; the timer only clears the note.
        unsafe { SetTimer(Some(self.hwnd), NOTE_TIMER, 1800, None) };
        self.invalidate();
    }

    fn open_settings(&mut self) {
        let is_settings = |t: &browser::Tab| t.url() == settings::SETTINGS_PAGE;
        if is_settings(self.browser.tab()) {
            return;
        }
        if let Some(i) = self.browser.tabs.iter().position(is_settings) {
            self.browser.select(i);
            self.switched_tab();
        } else if self.browser.tab().url().starts_with("sinter:") {
            self.navigate(settings::SETTINGS_PAGE.to_owned());
        } else {
            // Keep the web page the user is on.
            let req = self.browser.new_tab(settings::SETTINGS_PAGE.to_owned());
            self.switched_tab();
            self.start_load(req);
        }
    }

    fn reload(&mut self) {
        let req = self.browser.reload();
        self.start_load(req);
    }

    fn toggle_sidebar(&mut self) {
        self.sidebar = !self.sidebar;
        self.cache = None;
        self.invalidate();
    }

    fn zoom(&self) {
        // SAFETY: `hwnd` is live.
        unsafe {
            let cmd = if IsZoomed(self.hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            let _ = ShowWindow(self.hwnd, cmd);
        }
    }

    /// Resolved URL of the link under the content-relative point, if any.
    fn link_at(&self, chrome: &Chrome, x: f32, y: f32) -> Option<String> {
        let c = chrome.content;
        let z = self.browser.zoom();
        let tab = self.browser.tab();
        match (&self.cache, &tab.page) {
            (Some((_, list)), Some(page)) => page
                .link_at(
                    list,
                    (x - c.x) / z,
                    (y - c.y) / z + tab.scroll_y,
                    &self.view(chrome),
                )
                .and_then(|h| browser::resolve_link(tab.url(), h)),
            _ => None,
        }
    }

    /// Scroll state of the active tab for offset-dependent painting and hits.
    fn view(&self, chrome: &Chrome) -> sinter_render::View<'_> {
        sinter_render::View {
            scroll_y: self.browser.tab().scroll_y,
            height: chrome.content.h / self.browser.zoom(),
            scrolls: Some(&self.element_scroll),
        }
    }

    /// Scrolls the innermost scroll container under window point (`x`, `y`)
    /// that can still move in that direction; `false` when there is none.
    fn scroll_element(&mut self, x: f32, y: f32, dy: f32) -> bool {
        let chrome = self.chrome();
        if chrome.hit(x, y) != Hit::Content {
            return false;
        }
        let Some((_, list)) = &self.cache else {
            return false;
        };
        let (px, py) = self.page_point(&chrome, x, y);
        let target = list
            .scrollers_at(px, py, &self.view(&chrome))
            .into_iter()
            .find(|(_, at, max)| if dy > 0.0 { at < max } else { *at > 0.0 });
        match target {
            Some((node, at, max)) => {
                self.element_scroll.insert(node, (at + dy).clamp(0.0, max));
                self.invalidate();
                true
            }
            None => false,
        }
    }

    /// Pushes pointer and focus state to the active page (`:hover`, `:active`,
    /// `:focus`); repaints only when a style rule's match changed.
    fn update_interaction(&mut self) {
        let tab = self.browser.active;
        let focus = self.form_focus;
        let (hover, active) = (self.page_hover, self.page_pressed);
        let Some(page) = self.browser.tabs[tab].page.as_mut() else {
            return;
        };
        // Text fields show focus however they got it; other elements only from the keyboard.
        let focus_visible = focus.is_some_and(|f| {
            let doc = page.document();
            match doc.local_name(f) {
                Some("textarea") => true,
                Some("input") => !matches!(
                    doc.attr(f, "type").map(str::to_ascii_lowercase).as_deref(),
                    Some("checkbox" | "radio" | "submit" | "button" | "reset" | "image")
                ),
                _ => false,
            }
        });
        let state = sinter_render::ElementState {
            hover,
            active,
            focus,
            focus_visible,
        };
        if page.set_interaction(state) {
            self.cache = None;
            self.invalidate();
        }
    }

    /// Tracks the page element under the pointer for `:hover`.
    fn hover_page(&mut self, chrome: &Chrome, x: f32, y: f32, inside: bool) {
        let has_rules = self
            .browser
            .tab()
            .page
            .as_ref()
            .is_some_and(sinter_render::Page::has_state_rules);
        let el = if inside && has_rules {
            self.element_at(chrome, x, y)
        } else {
            None
        };
        if el != self.page_hover {
            self.page_hover = el;
            self.update_interaction();
        }
    }

    /// Element under a window point in the content area, if any.
    fn element_at(&self, chrome: &Chrome, x: f32, y: f32) -> Option<sinter_render::NodeId> {
        let c = chrome.content;
        let z = self.browser.zoom();
        let tab = self.browser.tab();
        match (&self.cache, &tab.page) {
            (Some((_, list)), Some(page)) => page.element_at(
                list,
                (x - c.x) / z,
                (y - c.y) / z + tab.scroll_y,
                &self.view(chrome),
            ),
            _ => None,
        }
    }

    fn click(&mut self, x: f32, y: f32) {
        let chrome = self.chrome();
        let was_open = self.popover;
        if self.popover {
            if self.popover_rect(&chrome).is_some_and(|r| r.contains(x, y)) {
                return;
            }
            self.popover = false;
            self.invalidate();
        }
        let hit = chrome.hit(x, y);
        if hit != Hit::Field {
            self.blur_field();
        }
        match hit {
            Hit::Close => {
                // SAFETY: `hwnd` is live.
                let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            Hit::Minimize => {
                // SAFETY: `hwnd` is live.
                let _ = unsafe { ShowWindow(self.hwnd, SW_MINIMIZE) };
            }
            Hit::Zoom => self.zoom(),
            Hit::Sidebar => self.toggle_sidebar(),
            Hit::Back => self.back(),
            Hit::Forward => self.forward(),
            Hit::Reload => self.reload(),
            Hit::Field => {
                if !self.field_focused {
                    self.focus_field();
                }
            }
            Hit::Shield => {
                // A click on the shield toggles; the close above must not reopen it.
                self.popover = !was_open;
                self.invalidate();
            }
            Hit::Tab(i) => {
                self.browser.select(i);
                self.switched_tab();
            }
            Hit::CloseTab(i) => self.close_tab(i),
            Hit::NewTab => self.new_tab(),
            Hit::Settings => self.open_settings(),
            Hit::Content => {
                // Resolve the link before scripts can change the page under the pointer.
                let link = self.link_at(&chrome, x, y);
                let i = self.browser.active;
                let target = self.element_at(&chrome, x, y);
                let proceed = match target {
                    Some(target) => self.browser.tabs[i].click(target),
                    None => true,
                };
                let fx = self.browser.tabs[i].js_effects();
                let script_navigated = fx.navigate.is_some();
                self.apply_js(i, fx);
                if !proceed || script_navigated {
                    return;
                }
                if let Some(t) = target
                    && self.form_click(i, t)
                {
                    return;
                }
                if let Some(url) = link {
                    self.navigate(url);
                } else if let Some(t) = target {
                    self.media_click(t);
                }
            }
            Hit::None | Hit::Caption => {}
        }
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        let chrome = self.chrome();
        let hit = chrome.hit(x, y);
        let link = if hit == Hit::Content {
            self.link_at(&chrome, x, y)
        } else {
            None
        };
        if hit != self.hover || link != self.hover_link {
            self.hover = hit;
            self.hover_link = link;
            self.invalidate();
        }
        self.hover_page(&chrome, x, y, hit == Hit::Content);
        if !self.tracking_mouse {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: `tme` is fully initialized and `hwnd` is live.
            self.tracking_mouse = unsafe { TrackMouseEvent(&mut tme) }.is_ok();
        }
    }

    fn max_scroll(&self) -> f32 {
        self.cache
            .as_ref()
            .map_or(0.0, |(_, l)| (l.height - self.viewport_h).max(0.0))
    }

    /// Scrolls by `dy` CSS pixels, animated unless `animate` is false or the
    /// system asks for reduced motion.
    fn scroll_by(&mut self, dy: f32, animate: bool) {
        let max = self.max_scroll();
        let key = (self.browser.active, self.browser.tab().page_id);
        if animate && !self.reduce_motion {
            let now = Instant::now();
            let from = self.browser.tab().scroll_y;
            let next = match self.smooth {
                Some((i, id, s)) if (i, id) == key => s.retarget(dy, max, now),
                _ => SmoothScroll::new(from, (from + dy).clamp(0.0, max), now),
            };
            if (next.target() - from).abs() < 0.5 && self.smooth.is_none() {
                return;
            }
            self.smooth = Some((key.0, key.1, next));
            // SAFETY: `hwnd` is live; the timer only advances the animation.
            unsafe { SetTimer(Some(self.hwnd), SCROLL_TIMER, 8, None) };
            self.scroll_tick();
            return;
        }
        // An immediate scroll continues from wherever an animation was heading.
        let base = match self.smooth.take() {
            Some((i, id, s)) if (i, id) == key => s.target(),
            _ => self.browser.tab().scroll_y,
        };
        let t = self.browser.tab_mut();
        let next = (base + dy).clamp(0.0, max);
        if next != t.scroll_y {
            t.scroll_y = next;
            self.invalidate();
        }
    }

    /// Advances the smooth scroll animation; stops its timer when done.
    fn scroll_tick(&mut self) {
        let key = (self.browser.active, self.browser.tab().page_id);
        let done = match self.smooth {
            Some((i, id, s)) if (i, id) == key => {
                let (y, done) = s.sample(Instant::now());
                self.browser.tab_mut().scroll_y = y;
                self.invalidate();
                done
            }
            _ => true,
        };
        if done {
            self.smooth = None;
            // SAFETY: `hwnd` is live; killing a missing timer is harmless.
            let _ = unsafe { KillTimer(Some(self.hwnd), SCROLL_TIMER) };
        }
    }

    /// Sets the page zoom, keeping the page point `anchor` DIPs below the
    /// content top in place.
    fn set_zoom(&mut self, zoom: f32, anchor: f32) {
        let old = self.browser.zoom();
        if (zoom - old).abs() < 0.001 {
            return;
        }
        self.smooth = None;
        let y = scroll::anchored_scroll(self.browser.tab().scroll_y, anchor, old, zoom);
        self.browser.set_zoom(zoom);
        self.browser.tab_mut().scroll_y = y;
        self.cache = None;
        self.invalidate();
    }

    /// Ctrl + wheel: whole notches step through presets, touchpad pinches
    /// (fractional deltas) zoom continuously around the pointer.
    fn wheel_zoom(&mut self, delta: f32, window_y: f32) {
        let z = self.browser.zoom();
        let next = if delta % 120.0 == 0.0 {
            scroll::zoom_step(z, delta > 0.0)
        } else {
            scroll::zoom_pinch(z, delta)
        };
        let c = self.chrome().content;
        self.set_zoom(next, (window_y - c.y).clamp(0.0, c.h));
    }

    /// Returns `true` if the key was handled.
    fn key_down(&mut self, vk: u16) -> bool {
        // SAFETY: GetKeyState has no preconditions.
        let (ctrl, shift) = unsafe {
            (
                GetKeyState(i32::from(VK_CONTROL.0)) < 0,
                GetKeyState(i32::from(VK_SHIFT.0)) < 0,
            )
        };
        if !ctrl && self.media_key(vk) {
            return true;
        }
        let key = |c: u8| vk == u16::from(c);
        // Character the key produces on the active layout (ignoring Ctrl), so
        // zoom shortcuts follow the printed key, e.g. Shift+0 for '=' on Turkish Q.
        let typed = if ctrl { typed_char(vk) } else { None };
        match (ctrl, shift) {
            (true, false) if key(b'T') => self.new_tab(),
            (true, false) if key(b'W') => self.close_tab(self.browser.active),
            (true, false) if key(b'L') => self.focus_field(),
            (true, false) if key(b'R') => self.reload(),
            (true, false) if key(b'D') => self.toggle_favorite(),
            (true, false) if key(b'F') => self.start_find(),
            (true, false) if key(b'C') && !self.field_focused && self.form_focus.is_none() => {
                self.copy_selection();
            }
            (true, false) if key(b'A') && !self.field_focused && self.form_focus.is_none() => {
                self.select_all_text();
            }
            (true, false) if vk == VK_OEM_COMMA.0 => self.open_settings(),
            (true, _)
                if vk == VK_OEM_PLUS.0 || vk == VK_ADD.0 || matches!(typed, Some('+' | '=')) =>
            {
                self.set_zoom(scroll::zoom_step(self.browser.zoom(), true), 0.0);
            }
            (true, _) if vk == VK_OEM_MINUS.0 || vk == VK_SUBTRACT.0 || typed == Some('-') => {
                self.set_zoom(scroll::zoom_step(self.browser.zoom(), false), 0.0);
            }
            (true, false) if typed == Some('0') || vk == VK_NUMPAD0.0 => self.set_zoom(1.0, 0.0),
            (true, true) if key(b'L') => self.toggle_sidebar(),
            (true, _) if vk == VK_TAB.0 => {
                self.browser.select_relative(if shift { -1 } else { 1 });
                self.switched_tab();
            }
            (true, true) if vk == VK_OEM_6.0 || vk == VK_OEM_4.0 => {
                self.browser
                    .select_relative(if vk == VK_OEM_6.0 { 1 } else { -1 });
                self.switched_tab();
            }
            (true, false) if (u16::from(b'1')..=u16::from(b'9')).contains(&vk) => {
                let n = self.browser.tabs.len();
                let i = if vk == u16::from(b'9') {
                    n - 1
                } else {
                    usize::from(vk - u16::from(b'1')).min(n - 1)
                };
                self.browser.select(i);
                self.switched_tab();
            }
            _ if vk == VK_F5.0 => self.reload(),
            _ if vk == VK_ESCAPE.0 && self.popover => {
                self.popover = false;
                self.invalidate();
            }
            _ if self.field_focused => return self.field_key(vk, ctrl),
            (false, _) if self.form_focus.is_some() => return self.form_key(vk),
            _ => {
                let page = (self.viewport_h - LINE_SCROLL).max(LINE_SCROLL);
                let dy = match vk {
                    k if k == VK_UP.0 => -LINE_SCROLL,
                    k if k == VK_DOWN.0 => LINE_SCROLL,
                    k if k == VK_PRIOR.0 => -page,
                    k if k == VK_NEXT.0 => page,
                    k if k == VK_SPACE.0 && shift => -page,
                    k if k == VK_SPACE.0 => page,
                    k if k == VK_HOME.0 => -f32::MAX / 2.0,
                    k if k == VK_END.0 => f32::MAX / 2.0,
                    _ => return false,
                };
                self.scroll_by(dy, true);
            }
        }
        true
    }

    fn field_key(&mut self, vk: u16, ctrl: bool) -> bool {
        let f = &mut self.field;
        match vk {
            k if k == VK_RETURN.0 && self.find_mode => {
                // SAFETY: GetKeyState has no preconditions.
                let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) < 0 };
                self.find_step(!shift);
                return true;
            }
            k if k == VK_RETURN.0 => {
                let input = f.text().trim().to_owned();
                if input.is_empty() {
                    self.blur_field();
                } else {
                    let url =
                        browser::interpret_input_with(&input, self.settings.search.query_prefix());
                    self.navigate(url);
                }
            }
            k if k == VK_ESCAPE.0 => self.blur_field(),
            k if k == VK_BACK.0 => {
                f.backspace();
                if self.find_mode {
                    self.update_find();
                }
            }
            k if k == VK_DELETE.0 => {
                f.delete();
                if self.find_mode {
                    self.update_find();
                }
            }
            k if k == VK_LEFT.0 => f.left(),
            k if k == VK_RIGHT.0 => f.right(),
            k if k == VK_HOME.0 => f.home(),
            k if k == VK_END.0 => f.end(),
            k if ctrl && k == u16::from(b'A') => f.select_all(),
            k if ctrl && k == u16::from(b'V') => {
                if let Some(text) = clipboard_text(self.hwnd) {
                    self.field.insert(&text.replace(['\r', '\n'], " "));
                }
            }
            _ => return false,
        }
        self.invalidate();
        true
    }

    // --- rendering ---------------------------------------------------------

    /// Re-reads the system colors under the chosen appearance.
    fn load_theme(&mut self) {
        if let Ok(theme) = Theme::load(self.settings.appearance) {
            self.theme = theme;
            self.apply_window_theme();
            self.invalidate();
        }
    }

    fn apply_window_theme(&self) {
        let dark = BOOL::from(self.theme.dark);
        // SAFETY: `hwnd` is our live top-level window; the attribute pointers
        // reference locals whose size matches the passed byte count.
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                size_of::<BOOL>() as u32,
            );
            // Mica is Windows 11 only; on Windows 10 this fails and the window stays opaque.
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&DWMSBT_MAINWINDOW).cast(),
                size_of_val(&DWMSBT_MAINWINDOW) as u32,
            );
            let _ = DwmExtendFrameIntoClientArea(
                self.hwnd,
                &MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                },
            );
        }
    }

    fn ensure_target(&mut self) -> Result<ID2D1HwndRenderTarget> {
        if let Some(t) = &self.target {
            return Ok(t.clone());
        }
        // SAFETY: `hwnd` is live; all structures are fully initialized locals.
        let target = unsafe {
            let mut rc = RECT::default();
            GetClientRect(self.hwnd, &mut rc)?;
            let dpi = GetDpiForWindow(self.hwnd) as f32;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U {
                    width: rc.right as u32,
                    height: rc.bottom as u32,
                },
                // Waiting for the display would hold up this thread, 40 ms a frame while other
                // programs keep the GPU busy. Windows composes the window, so nothing tears.
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            self.d2d.CreateHwndRenderTarget(&props, &hwnd_props)?
        };
        self.target = Some(target.clone());
        Ok(target)
    }

    /// Renews a dropped layout, as `:active` styles do on every press: what is at a point
    /// is looked up in it.
    fn ensure_layout(&mut self) {
        let (c, z) = (self.chrome().content, self.browser.zoom());
        self.display_list(c.w / z, c.h / z);
    }

    /// Lays the active page out at `width` unless the cached list already matches.
    fn display_list(&mut self, width: f32, height: f32) -> DisplayList {
        let tab = &mut self.browser.tabs[self.browser.active];
        let Some(page) = tab.page.as_mut() else {
            return DisplayList::default();
        };
        if page.set_viewport(width, height) {
            self.cache = None;
        }
        if let Some((w, list)) = &self.cache
            && (*w - width).abs() < 0.5
        {
            return list.clone();
        }
        self.fonts.set_page_fonts(page);
        let list = page.layout(width, &*self.fonts);
        self.cache = Some((width, list.clone()));
        self.cache_gen += 1;
        list
    }

    fn paint(&mut self) -> Result<()> {
        let target = self.ensure_target()?;
        // Transparent: Mica shows through.
        let result = self.draw(&target, D2D1_COLOR_F::default());
        if let Err(e) = &result
            && e.code() == D2DERR_RECREATE_TARGET
        {
            self.target = None;
            self.bitmaps.borrow_mut().clear();
            self.canvas_bitmaps.borrow_mut().clear();
            return Ok(());
        }
        result
    }

    /// Moves the tabs on towards their places in `chrome`.
    fn move_tabs(&mut self, chrome: &Chrome) {
        let places = chrome.tabs.iter().map(|slot| {
            let tab = &self.browser.tabs[slot.index];
            Place {
                id: tab.id,
                title: tab.display_title(),
                active: slot.active,
                rect: slot.rect,
            }
        });
        let places = places.collect();
        let was_moving = self.tab_strip.is_moving();
        self.tab_strip.update(
            places,
            (self.client_size().0, chrome.content.x),
            !self.reduce_motion,
            Instant::now(),
        );
        if self.tab_strip.is_moving() && !was_moving {
            // SAFETY: `hwnd` is live; the timer only triggers repaints.
            unsafe { SetTimer(Some(self.hwnd), TAB_TIMER, 8, None) };
        }
    }

    fn draw(&mut self, target: &ID2D1RenderTarget, backdrop: D2D1_COLOR_F) -> Result<()> {
        let chrome = self.chrome();
        let content = chrome.content;
        let z = self.browser.zoom();
        self.viewport_h = content.h / z;
        let (vw, vh) = (content.w / z, content.h / z);
        let active = self.browser.active;
        if let Some(fx) = self.browser.tabs[active].set_viewport(vw, vh) {
            self.apply_js(active, fx);
        }
        let list = self.display_list(vw, vh);
        self.ensure_text_index(&list);
        let max_scroll = self.max_scroll();
        {
            let t = self.browser.tab_mut();
            t.scroll_y = t.scroll_y.clamp(0.0, max_scroll);
            t.set_layout(list.boxes.clone(), (vw, list.height));
        }
        // Observers of newly laid out elements report from a timer.
        self.arm_js_timer();
        self.move_tabs(&chrome);
        // SAFETY: `target` is live; every call inside goes to live COM objects
        // owned by `self` or created in this scope.
        unsafe {
            target.BeginDraw();
            target.Clear(Some(&backdrop));
            let brush = target.CreateSolidColorBrush(&self.theme.foreground, None)?;
            let p = Painter {
                target,
                brush: &brush,
                stroke: &self.stroke,
                fonts: &self.fonts,
            };
            if self.is_full_screen() {
                self.paint_full_screen(&p)?;
            } else {
                self.paint_content(&p, &chrome, &list)?;
                self.paint_sidebar(&p, &chrome)?;
                self.paint_toolbar(&p, &chrome)?;
                if self.popover {
                    self.paint_popover(&p, &chrome)?;
                }
            }
            target.EndDraw(None, None)
        }
    }

    fn paint_content(&self, p: &Painter<'_>, chrome: &Chrome, list: &DisplayList) -> Result<()> {
        let t = &self.theme;
        let c = chrome.content;
        let tab = self.browser.tab();
        let colors = ContentColors::for_page(tab.page.as_ref(), t);
        p.fill(c, 0.0, colors.canvas.unwrap_or(t.layer()));
        let z = self.browser.zoom();
        p.clip(c, |p| {
            // Page coordinates are CSS px: scale by the zoom around the content origin.
            let mut prev = Matrix3x2::identity();
            // SAFETY: `prev` is a local the target writes its transform into.
            unsafe { p.target.GetTransform(&mut prev) };
            let page = Matrix3x2 {
                M11: z * prev.M11,
                M12: z * prev.M12,
                M21: z * prev.M21,
                M22: z * prev.M22,
                M31: c.x * prev.M11 + c.y * prev.M21 + prev.M31,
                M32: c.x * prev.M12 + c.y * prev.M22 + prev.M32,
            };
            // SAFETY: `page` is a local; the previous transform is restored below.
            unsafe { p.target.SetTransform(&page) };
            let mut result = App::paint_page_items(
                &self.theme,
                &self.bitmaps,
                p,
                list,
                &colors,
                &sinter_render::View {
                    scroll_y: tab.scroll_y,
                    height: c.h / z,
                    scrolls: Some(&self.element_scroll),
                },
                &Live {
                    video: &|n| self.media_view(n),
                    bitmaps: &self.canvas_bitmaps,
                    frame: &|n| tab.realm.as_ref()?.canvas_frame(n),
                },
            );
            // Focus ring around the page field that receives typing.
            if let Some(field) = self.form_focus
                && let Some(r) = list.items.iter().find_map(|i| match i {
                    DisplayItem::Rect {
                        rect,
                        node: Some(n),
                        ..
                    } if *n == field => Some(*rect),
                    _ => None,
                })
                && result.is_ok()
            {
                p.stroke_rect_w(
                    R::new(
                        r.x - 1.0,
                        r.y - 1.0 - tab.scroll_y,
                        r.width + 2.0,
                        r.height + 2.0,
                    ),
                    5.0,
                    t.accent,
                    2.0,
                );
                result = Ok(());
            }
            if result.is_ok() {
                self.paint_text_highlights(p, tab.scroll_y);
            }
            // SAFETY: restores the transform read above.
            unsafe { p.target.SetTransform(&prev) };
            result
        })?;

        // Overlay scroll indicator.
        if list.height > c.h / z {
            let track = c.h - 16.0;
            let thumb = (track * (c.h / z) / list.height).max(32.0);
            let top = c.y + 8.0 + (track - thumb) * (tab.scroll_y / self.max_scroll().max(1.0));
            p.fill(
                R::new(c.right() - 7.0, top, 3.5, thumb),
                1.75,
                alpha(t.foreground, 0.38),
            );
        }
        self.paint_content_overlays(p, chrome)
    }

    /// Paints display items in page coordinates (the target is already scaled
    /// by the zoom); `visible_h` is the viewport height in CSS px.
    fn paint_page_items(
        theme: &Theme,
        bitmaps: &BitmapCache,
        p: &Painter<'_>,
        list: &DisplayList,
        colors: &ContentColors,
        view: &sinter_render::View<'_>,
        live: &Live<'_>,
    ) -> Result<()> {
        let t = theme;
        live.forget_other_canvases(list);
        {
            let ox = 0.0;
            let dys = list.offsets(view);
            let c = R::new(0.0, 0.0, 0.0, view.height);
            // Open clips and opacity groups (`true`); all are closed even when an
            // item fails.
            let mut open: Vec<bool> = Vec::new();
            // Depth of nested groups inside an invisible one.
            let mut invisible = 0usize;
            let res = (|| -> Result<()> {
                for (item, dy) in list.items.iter().zip(&dys) {
                    let oy = dy - view.scroll_y;
                    match item {
                        DisplayItem::PushOpacity { opacity }
                            if invisible > 0 || *opacity <= 0.0 =>
                        {
                            invisible += 1;
                        }
                        DisplayItem::PopOpacity if invisible > 0 => invisible -= 1,
                        _ if invisible > 0 => {}
                        DisplayItem::PushOpacity { opacity } => {
                            p.push_opacity(*opacity);
                            open.push(true);
                        }
                        DisplayItem::PopOpacity | DisplayItem::PopClip => p.close(open.pop()),
                        DisplayItem::PushOffset { .. }
                        | DisplayItem::PopOffset
                        | DisplayItem::Hit { .. } => {}
                        DisplayItem::PushClip { rect: r } => {
                            p.push_clip(R::new(ox + r.x, oy + r.y, r.width, r.height));
                            open.push(false);
                        }
                        DisplayItem::Gradient {
                            rect: r,
                            angle,
                            stops,
                            radius,
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            let stops: Vec<_> = stops
                                .iter()
                                .map(|(color, at)| (colors.resolve(*color, t), *at))
                                .collect();
                            p.fill_gradient(
                                R::new(ox + r.x, oy + r.y, r.width, r.height),
                                *radius,
                                *angle,
                                &stops,
                            )?;
                        }
                        DisplayItem::Rect {
                            rect: r,
                            color,
                            radius,
                            ..
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            p.fill(
                                R::new(ox + r.x, oy + r.y, r.width, r.height),
                                *radius,
                                colors.resolve(*color, t),
                            );
                        }
                        DisplayItem::Border {
                            rect: r,
                            width,
                            color,
                            radius,
                            ..
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            // The stroke is centred on its path: inset by half the width.
                            let h = width / 2.0;
                            p.stroke_rect_w(
                                R::new(
                                    ox + r.x + h,
                                    oy + r.y + h,
                                    r.width - width,
                                    r.height - width,
                                ),
                                (radius - h).max(0.0),
                                colors.resolve(*color, t),
                                *width,
                            );
                        }
                        DisplayItem::Image {
                            rect: r,
                            image,
                            tint,
                            ..
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            let dst = R::new(ox + r.x, oy + r.y, r.width, r.height);
                            if let Some(tint) = tint {
                                let bmp = App::bitmap(bitmaps, p.target, &image.0)?;
                                p.fill_mask(&bmp, &d2d_rect(dst), colors.resolve(*tint, t));
                                continue;
                            }
                            p.image(bitmaps, image, dst)?;
                        }
                        DisplayItem::Canvas { rect: r, node } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            // Without a bitmap the box stays empty.
                            if let Some(bmp) = live.canvas(p.target, *node) {
                                p.bitmap(&bmp, R::new(ox + r.x, oy + r.y, r.width, r.height));
                            }
                        }
                        DisplayItem::Video {
                            rect: r,
                            node,
                            poster,
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            let dst = R::new(ox + r.x, oy + r.y, r.width, r.height);
                            media_ui::paint(
                                t,
                                colors.dark,
                                bitmaps,
                                p,
                                dst,
                                poster.as_ref(),
                                &(live.video)(*node),
                            )?;
                        }
                        DisplayItem::Text {
                            rect: r,
                            text,
                            font,
                            color,
                            underline,
                            ..
                        } => {
                            if oy + r.y > c.bottom() || oy + r.y + r.height < c.y {
                                continue;
                            }
                            // `font-size: 0` hides text; DirectWrite rejects that size.
                            if font.size <= 0.0 {
                                continue;
                            }
                            let color = colors.resolve(*color, t);
                            let dst = R::new(ox + r.x, oy + r.y, r.width + font.size, r.height);
                            p.text(text, dst, PAGE_FONT, *font, color, false)?;
                            if *underline {
                                let base = oy + r.y + r.height / 2.0 + font.size * 0.42;
                                p.fill(
                                    R::new(ox + r.x, base, r.width, (font.size / 14.0).max(1.0)),
                                    0.0,
                                    color,
                                );
                            }
                        }
                    }
                }
                Ok(())
            })();
            while let Some(group) = open.pop() {
                p.close(Some(group));
            }
            res?;
        }
        Ok(())
    }

    /// Overlays drawn above the page in window coordinates.
    fn paint_content_overlays(&self, p: &Painter<'_>, chrome: &Chrome) -> Result<()> {
        let t = &self.theme;
        let c = chrome.content;

        // Status overlay: the hovered link (Safari's status bar), else a note.
        if let Some(url) = self.hover_link.as_ref().or(self.note.as_ref()) {
            let font = ui_font(12.0, 400);
            let text = self.fonts.fit(url, font, c.w * 0.6);
            let w = self.fonts.measure(&text, font) + 20.0;
            let r = R::new(c.x + 8.0, c.bottom() - 30.0, w, 22.0);
            p.fill(
                r,
                6.0,
                if t.dark {
                    alpha(t.background, 0.9)
                } else {
                    alpha(t.background, 0.95)
                },
            );
            p.stroke_rect(r, 6.0, t.hairline());
            p.text(
                &text,
                R::new(r.x + 10.0, r.y, w, r.h),
                UI_FONT,
                font,
                t.secondary(),
                false,
            )?;
        }

        // Hairline under the toolbar.
        p.fill(
            R::new(0.0, TOOLBAR_H - 1.0, chrome.width, 1.0),
            0.0,
            t.hairline(),
        );
        Ok(())
    }

    fn paint_sidebar(&self, p: &Painter<'_>, chrome: &Chrome) -> Result<()> {
        let Some(sb) = chrome.sidebar else {
            return Ok(());
        };
        let t = &self.theme;
        p.fill(R::new(sb.right() - 1.0, sb.y, 1.0, sb.h), 0.0, t.hairline());
        let header = ui_font(11.0, 600);
        let row = ui_font(13.0, 400);
        let mut y = sb.y + 14.0;
        let n = self.browser.tabs.len();
        let sections: [(&str, Option<String>, &str); 3] = [
            (
                "Tab Groups",
                Some(format!("{n} Tab{}", if n == 1 { "" } else { "s" })),
                "",
            ),
            ("Bookmarks", None, "No bookmarks yet"),
            ("Reading List", None, "No items"),
        ];
        for (title, selected, empty) in sections {
            p.text(
                title,
                R::new(sb.x + 18.0, y, sb.w - 36.0, 18.0),
                UI_FONT,
                header,
                t.secondary(),
                false,
            )?;
            y += 22.0;
            if let Some(label) = selected {
                let r = R::new(sb.x + 10.0, y, sb.w - 20.0, 28.0);
                p.fill(r, 6.0, alpha(t.foreground, 0.1));
                p.text(
                    &label,
                    R::new(r.x + 10.0, r.y, r.w - 20.0, r.h),
                    UI_FONT,
                    row,
                    t.foreground,
                    false,
                )?;
            } else {
                p.text(
                    empty,
                    R::new(sb.x + 20.0, y, sb.w - 40.0, 28.0),
                    UI_FONT,
                    row,
                    t.tertiary(),
                    false,
                )?;
            }
            y += 44.0;
        }
        Ok(())
    }

    fn paint_toolbar(&self, p: &Painter<'_>, chrome: &Chrome) -> Result<()> {
        let t = &self.theme;
        let tab = self.browser.tab();

        // Traffic lights.
        let lights_hover = matches!(self.hover, Hit::Close | Hit::Minimize | Hit::Zoom);
        for (i, r) in chrome.lights.iter().enumerate() {
            let color = if self.window_active || lights_hover {
                LIGHTS[i]
            } else {
                alpha(t.foreground, 0.22)
            };
            let (cx, cy) = r.center();
            p.circle(cx, cy, r.w / 2.0, color);
            p.circle_outline(cx, cy, r.w / 2.0 - 0.25, alpha(LIGHT_GLYPH, 0.25));
            if lights_hover {
                let g = 2.6;
                match i {
                    0 => {
                        p.line(cx - g, cy - g, cx + g, cy + g, 1.2, LIGHT_GLYPH);
                        p.line(cx - g, cy + g, cx + g, cy - g, 1.2, LIGHT_GLYPH);
                    }
                    1 => p.line(cx - g - 0.5, cy, cx + g + 0.5, cy, 1.3, LIGHT_GLYPH),
                    _ => {
                        p.line(cx - g - 0.5, cy, cx + g + 0.5, cy, 1.3, LIGHT_GLYPH);
                        p.line(cx, cy - g - 0.5, cx, cy + g + 0.5, 1.3, LIGHT_GLYPH);
                    }
                }
            }
        }

        let hover_fill = |r: R, hit: Hit, enabled: bool| {
            if enabled && self.hover == hit {
                p.fill(r, 6.0, t.hover_fill());
            }
        };

        // Sidebar button (rounded rectangle with a divider, like "sidebar.left").
        let sb = chrome.sidebar_button;
        hover_fill(sb, Hit::Sidebar, true);
        let (cx, cy) = sb.center();
        p.stroke_rect_w(
            R::new(cx - 8.5, cy - 6.5, 17.0, 13.0),
            3.0,
            t.secondary(),
            1.5,
        );
        p.line(cx - 3.0, cy - 6.0, cx - 3.0, cy + 6.0, 1.5, t.secondary());

        // Back / forward chevrons.
        for (r, hit, enabled, dir) in [
            (chrome.back, Hit::Back, tab.can_go_back(), -1.0),
            (chrome.forward, Hit::Forward, tab.can_go_forward(), 1.0),
        ] {
            hover_fill(r, hit, enabled);
            let (cx, cy) = r.center();
            let color = if enabled { t.secondary() } else { t.tertiary() };
            p.line(cx - 3.5 * dir, cy - 7.0, cx + 3.5 * dir, cy, 2.0, color);
            p.line(cx + 3.5 * dir, cy, cx - 3.5 * dir, cy + 7.0, 2.0, color);
        }

        // Tabs; the active one is the smart search field.
        let (leaving, staying): (Vec<&Shown>, Vec<&Shown>) =
            self.tab_strip.tabs().iter().partition(|t| t.leaving);
        for shown in leaving {
            self.paint_moving(p, shown, |p| {
                let fill = if shown.place.active {
                    t.field_fill(false)
                } else {
                    t.inactive_tab_fill()
                };
                p.fill(shown.rect, 8.0, fill);
                self.paint_tab_title(p, shown, 8.0, t.secondary())
            })?;
        }
        for (i, shown) in staying.into_iter().enumerate() {
            // The chrome as it is on the way there.
            let mut moved = chrome.clone();
            let slot = &mut moved.tabs[i];
            slot.close.x += shown.rect.x - slot.rect.x;
            slot.rect = shown.rect;
            let slot = moved.tabs[i];
            self.paint_moving(p, shown, |p| {
                if slot.active {
                    self.paint_field(p, &moved, slot.rect)?;
                    self.paint_tab_close(p, &slot, true);
                    return Ok(());
                }
                let hovered =
                    matches!(self.hover, Hit::Tab(i) | Hit::CloseTab(i) if i == slot.index);
                let (fill, text) = if hovered {
                    (t.hover_fill(), t.foreground)
                } else {
                    (t.inactive_tab_fill(), t.secondary())
                };
                p.fill(slot.rect, 8.0, fill);
                // Beside the close button, or all of a tab that is too narrow for one.
                self.paint_tab_title(p, shown, slot.close.w + 8.0, text)?;
                self.paint_tab_close(p, &slot, hovered);
                Ok(())
            })?;
        }

        // New tab.
        let nt = chrome.new_tab;
        hover_fill(nt, Hit::NewTab, true);
        let (cx, cy) = nt.center();
        p.line(cx - 7.0, cy, cx + 7.0, cy, 1.8, t.secondary());
        p.line(cx, cy - 7.0, cx, cy + 7.0, 1.8, t.secondary());

        let gear = chrome.settings;
        hover_fill(gear, Hit::Settings, true);
        p.text(
            ICON_SETTINGS,
            gear,
            ICON_FONT,
            ui_font(16.0, 400),
            t.secondary(),
            true,
        )?;
        Ok(())
    }

    /// Paints one tab with `f`, cut off at its sides and faded while it moves.
    fn paint_moving(
        &self,
        p: &Painter<'_>,
        shown: &Shown,
        f: impl FnOnce(&Painter<'_>) -> Result<()>,
    ) -> Result<()> {
        if !self.tab_strip.is_moving() {
            return f(p);
        }
        if shown.rect.w < 1.0 || shown.opacity <= 0.0 {
            return Ok(());
        }
        // Room for the focus ring.
        let r = shown.rect;
        let r = R::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0);
        p.clip(r, |p| {
            if shown.opacity >= 1.0 {
                return f(p);
            }
            p.push_opacity(shown.opacity);
            let result = f(p);
            p.close(Some(true));
            result
        })
    }

    /// Title of an inactive tab, in the middle of what is right of `side`.
    fn paint_tab_title(
        &self,
        p: &Painter<'_>,
        shown: &Shown,
        side: f32,
        color: D2D1_COLOR_F,
    ) -> Result<()> {
        let r = shown.rect;
        let label = R::new(r.x + side, r.y, r.w - side - 8.0, r.h);
        if label.w <= 0.0 {
            return Ok(());
        }
        let font = ui_font(12.0, 400);
        let title = self.fonts.fit(&shown.place.title, font, label.w);
        p.text(&title, label, UI_FONT, font, color, true)
    }

    /// The close button of a tab. Always there, not only under the pointer, so that it can be
    /// found; `strong` for the active tab and the one under the pointer.
    fn paint_tab_close(&self, p: &Painter<'_>, slot: &crate::chrome::TabSlot, strong: bool) {
        if slot.close.w <= 0.0 {
            return;
        }
        let t = &self.theme;
        if self.hover == Hit::CloseTab(slot.index) {
            p.fill(slot.close, 4.0, t.hover_fill());
        }
        let color = if strong { t.secondary() } else { t.tertiary() };
        let (cx, cy) = slot.close.center();
        p.line(cx - 3.5, cy - 3.5, cx + 3.5, cy + 3.5, 1.4, color);
        p.line(cx - 3.5, cy + 3.5, cx + 3.5, cy - 3.5, 1.4, color);
    }

    fn report(&self) -> browser::ConnectionReport {
        let tab = self.browser.tab();
        browser::connection_report(tab.url(), tab.diag.as_ref())
    }

    /// Popover frame below the shield, sized to its content.
    fn popover_rect(&self, chrome: &Chrome) -> Option<R> {
        if !self.popover {
            return None;
        }
        let r = self.report();
        let h = POP_PAD * 2.0
            + POP_HEAD
            + r.rows.len() as f32 * POP_ROW
            + if r.notes.is_empty() {
                0.0
            } else {
                10.0 + r.notes.len() as f32 * POP_NOTE
            };
        let sh = chrome.shield();
        let x = (sh.x - 12.0).clamp(8.0, (chrome.width - POP_W - 8.0).max(8.0));
        Some(R::new(x, chrome.field().bottom() + 8.0, POP_W, h))
    }

    fn paint_popover(&self, p: &Painter<'_>, chrome: &Chrome) -> Result<()> {
        let Some(r) = self.popover_rect(chrome) else {
            return Ok(());
        };
        let t = &self.theme;
        let report = self.report();
        // Soft shadow, then the panel.
        for (grow, a) in [(6.0, 0.04), (3.0, 0.06), (1.0, 0.08)] {
            p.fill(
                R::new(
                    r.x - grow,
                    r.y - grow + 3.0,
                    r.w + grow * 2.0,
                    r.h + grow * 2.0,
                ),
                12.0 + grow,
                alpha(LIGHT_GLYPH, a / 0.55),
            );
        }
        let panel = if t.dark {
            D2D1_COLOR_F {
                a: 1.0,
                ..mix(t.background, t.foreground, 0.08)
            }
        } else {
            t.background
        };
        p.fill(r, 12.0, panel);
        p.stroke_rect(r, 12.0, t.hairline());

        let x = r.x + POP_PAD;
        let w = r.w - POP_PAD * 2.0;
        let mut y = r.y + POP_PAD;
        let accent = !report.notes.is_empty() || report.headline == "Server name encrypted";
        p.text(
            ICON_SHIELD,
            R::new(x, y, 22.0, 26.0),
            ICON_FONT,
            ui_font(16.0, 400),
            if accent { t.accent } else { t.secondary() },
            false,
        )?;
        p.text(
            report.headline,
            R::new(x + 28.0, y, w - 28.0, 26.0),
            UI_FONT,
            ui_font(15.0, 600),
            t.foreground,
            false,
        )?;
        y += POP_HEAD;
        let label = ui_font(12.0, 400);
        let value = ui_font(12.0, 500);
        for (k, v) in &report.rows {
            p.text(
                k,
                R::new(x, y, 96.0, POP_ROW),
                UI_FONT,
                label,
                t.secondary(),
                false,
            )?;
            let v = self.fonts.fit(v, value, w - 100.0);
            p.text(
                &v,
                R::new(x + 100.0, y, w - 100.0, POP_ROW),
                UI_FONT,
                value,
                t.foreground,
                false,
            )?;
            y += POP_ROW;
        }
        if !report.notes.is_empty() {
            y += 4.0;
            p.fill(R::new(x, y, w, 1.0), 0.0, t.hairline());
            y += 6.0;
            for n in &report.notes {
                let n = self.fonts.fit(n, label, w);
                p.text(
                    &n,
                    R::new(x, y, w, POP_NOTE),
                    UI_FONT,
                    label,
                    t.accent,
                    false,
                )?;
                y += POP_NOTE;
            }
        }
        Ok(())
    }

    fn paint_field(&self, p: &Painter<'_>, chrome: &Chrome, f: R) -> Result<()> {
        let t = &self.theme;
        let tab = self.browser.tab();
        let radius = 9.0;
        if self.field_focused {
            // Focus ring (accent, outside the field).
            p.stroke_rect_w(
                R::new(f.x - 1.5, f.y - 1.5, f.w + 3.0, f.h + 3.0),
                radius + 1.5,
                alpha(t.accent, 0.55),
                3.0,
            );
        }
        p.fill(f, radius, t.field_fill(self.field_focused));
        if !t.dark && !self.field_focused {
            p.stroke_rect(f, radius, t.hairline());
        }

        // Privacy shield: accent while the page came over HTTPS with DoH.
        let shield = chrome.shield();
        let shield_color = if tab.url().starts_with("https://") {
            t.accent
        } else {
            t.secondary()
        };
        p.text(
            ICON_SHIELD,
            shield,
            ICON_FONT,
            ui_font(13.0, 400),
            shield_color,
            true,
        )?;

        let font = ui_font(13.0, 400);
        let text_x = shield.right() + 4.0;
        let text_r = R::new(text_x, f.y, (f.right() - 34.0 - text_x).max(0.0), FIELD_H);
        if self.field_focused {
            let text = self.field.text();
            let caret_x = self.fonts.measure(&text[..self.field.caret()], font);
            let scroll = (caret_x - text_r.w + 6.0).max(0.0);
            p.clip(text_r, |p| {
                if text.is_empty() {
                    p.text(
                        if self.find_mode {
                            "Find on page"
                        } else {
                            "Search or enter website name"
                        },
                        text_r,
                        UI_FONT,
                        font,
                        t.tertiary(),
                        false,
                    )?;
                } else if self.field.is_all_selected() {
                    let w = self.fonts.measure(text, font);
                    p.fill(
                        R::new(text_r.x - scroll, f.y + 7.0, w, FIELD_H - 14.0),
                        3.0,
                        alpha(t.accent, 0.35),
                    );
                }
                let wide = R::new(text_r.x - scroll, f.y, text_r.w + scroll + 400.0, FIELD_H);
                p.text(text, wide, UI_FONT, font, t.foreground, false)?;
                if !self.field.is_all_selected() {
                    let x = text_r.x - scroll + caret_x;
                    p.fill(R::new(x, f.y + 8.0, 1.5, FIELD_H - 16.0), 0.0, t.accent);
                }
                Ok(())
            })?;
        } else {
            let host = browser::display_host(tab.url());
            let (label, color) = if host.is_empty() {
                ("Search or enter website name".to_owned(), t.tertiary())
            } else {
                (host, t.foreground)
            };
            let label = self.fonts.fit(&label, font, text_r.w);
            p.text(&label, text_r, UI_FONT, font, color, true)?;
        }

        // Reload / stop.
        let rl = chrome.reload();
        if self.hover == Hit::Reload {
            p.fill(rl, 5.0, t.hover_fill());
        }
        let icon = if tab.is_loading() {
            ICON_STOP
        } else {
            ICON_RELOAD
        };
        p.text(icon, rl, ICON_FONT, ui_font(12.0, 400), t.secondary(), true)?;

        // Loading progress along the bottom edge of the field (indeterminate).
        if tab.is_loading() {
            let bar_y = f.bottom() - 2.5;
            p.clip(R::new(f.x + radius, bar_y, f.w - radius * 2.0, 2.5), |p| {
                if self.reduce_motion {
                    p.fill(R::new(f.x, bar_y, f.w, 2.5), 0.0, alpha(t.accent, 0.6));
                } else {
                    let phase = (self.animation_tick % 90) as f32 / 90.0;
                    let seg = f.w * 0.3;
                    let x = f.x - seg + (f.w + seg) * phase;
                    p.fill(R::new(x, bar_y, seg, 2.5), 1.25, t.accent);
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

/// Thin drawing helper over a render target, in DIPs.
/// Direct2D bitmaps of decoded images, keyed by the decoded image's address.
use windows::Win32::Graphics::Direct2D::ID2D1RenderTarget;

type BitmapCache = RefCell<HashMap<usize, (Weak<sinter_render::DecodedImage>, ID2D1Bitmap)>>;

/// Copies premultiplied BGRA8 pixels into a new bitmap of `target`.
fn create_bitmap(
    target: &ID2D1RenderTarget,
    (width, height): (u32, u32),
    pixels: &[u8],
) -> Result<ID2D1Bitmap> {
    if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes, checked above; Direct2D
    // copies them during the call.
    unsafe {
        target.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(pixels.as_ptr().cast::<c_void>()),
            width * 4,
            &props,
        )
    }
}

/// Direct2D bitmaps of canvases with the version of their pixels.
type CanvasBitmaps = RefCell<HashMap<sinter_render::NodeId, (u64, ID2D1Bitmap)>>;

/// The videos and canvases of the page being painted, as they are now.
struct Live<'a> {
    video: &'a dyn Fn(sinter_render::NodeId) -> MediaView,
    bitmaps: &'a CanvasBitmaps,
    frame: &'a dyn Fn(sinter_render::NodeId) -> Option<sinter_js::CanvasFrame>,
}

impl Live<'_> {
    /// Drops the bitmaps of canvases that are not in `list`.
    fn forget_other_canvases(&self, list: &DisplayList) {
        let mut bitmaps = self.bitmaps.borrow_mut();
        if bitmaps.is_empty() {
            return;
        }
        let shown: std::collections::HashSet<_> = (list.items.iter())
            .filter_map(|i| match i {
                DisplayItem::Canvas { node, .. } => Some(*node),
                _ => None,
            })
            .collect();
        bitmaps.retain(|n, _| shown.contains(n));
    }

    /// The canvas as it is now, converted only if it changed since the last time.
    /// `None` if it is blank or Direct2D cannot hold it.
    fn canvas(
        &self,
        target: &ID2D1RenderTarget,
        node: sinter_render::NodeId,
    ) -> Option<ID2D1Bitmap> {
        let frame = (self.frame)(node)?;
        let mut bitmaps = self.bitmaps.borrow_mut();
        if let Some((version, bmp)) = bitmaps.get(&node)
            && *version == frame.version
        {
            return Some(bmp.clone());
        }
        let mut pixels = frame.image.premultiplied_pixels().to_vec();
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        let size = (frame.image.width(), frame.image.height());
        let bmp = create_bitmap(target, size, &pixels).ok()?;
        bitmaps.insert(node, (frame.version, bmp.clone()));
        Some(bmp)
    }
}

/// A resource of a page to load.
enum Wanted {
    Image(sinter_js::ImageRequest),
    Font(String),
}

/// A resource of a page that was loaded, or failed.
enum Resource {
    Image(sinter_render::ImageKey, Option<crate::loader::LoadedImage>),
    Font(String, Option<Vec<u8>>),
}

/// What the page and its scripts want loaded and have not asked for yet.
fn wanted_resources(
    page: &mut sinter_render::Page,
    for_scripts: Vec<sinter_js::ImageRequest>,
) -> Vec<Wanted> {
    let of_page = page.take_image_requests().into_iter();
    of_page
        .map(|key| sinter_js::ImageRequest { key, data: None })
        .chain(for_scripts)
        .map(Wanted::Image)
        .chain(page.take_font_requests().into_iter().map(Wanted::Font))
        .collect()
}

/// Loads `wanted` for a page of `origin` on worker threads, which call `done`.
fn fetch_resources(
    wanted: Vec<Wanted>,
    origin: &str,
    done: impl Fn(Resource) + Clone + Send + 'static,
) {
    let workers = wanted.len().min(IMAGE_WORKERS);
    let queue = Arc::new(std::sync::Mutex::new(wanted));
    for _ in 0..workers {
        let (queue, origin, done) = (Arc::clone(&queue), origin.to_owned(), done.clone());
        std::thread::spawn(move || {
            loop {
                let next = queue.lock().ok().and_then(|mut q| q.pop());
                let Some(next) = next else { break };
                done(fetch_resource(next, &origin));
            }
        });
    }
}

fn fetch_resource(wanted: Wanted, origin: &str) -> Resource {
    match wanted {
        Wanted::Font(url) => {
            let font = crate::loader::fetch_font(&url)
                .inspect_err(|e| eprintln!("[font] {url}: {e}"))
                .ok();
            Resource::Font(url, font)
        }
        Wanted::Image(sinter_js::ImageRequest { key, data }) => {
            let image = match data {
                Some(bytes) => crate::loader::own_image(&bytes),
                None => crate::loader::fetch_image(&key, origin),
            };
            let image = image
                .inspect_err(|e| {
                    let url: String = key.url.chars().take(200).collect();
                    eprintln!("[image] {url}: {e}");
                })
                .ok();
            Resource::Image(key, image)
        }
    }
}

/// Fetches the images and web fonts a page refers to (headless rendering).
fn load_resources(page: &mut sinter_render::Page, origin: &str) {
    let wanted = page.take_image_requests();
    let fetched: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = wanted
            .chunks(wanted.len().div_ceil(6).max(1))
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|k| (k.clone(), crate::loader::fetch_image(k, origin).ok()))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        jobs.into_iter()
            .flat_map(|j| j.join().unwrap_or_default())
            .collect()
    });
    for (key, loaded) in fetched {
        let clean = loaded.as_ref().is_some_and(|l| l.clean);
        page.set_image(&key, loaded.map(|l| l.image), clean);
    }
    let fonts: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = page
            .take_font_requests()
            .into_iter()
            .map(|u| s.spawn(move || (u.clone(), crate::loader::fetch_font(&u).ok())))
            .collect();
        jobs.into_iter().filter_map(|j| j.join().ok()).collect()
    });
    for (u, data) in fonts {
        if !page.set_font(&u, data) {
            eprintln!("[font] {u}: not loaded");
        }
    }
}

/// Renders `url` without a window into a PNG at `out` (`width` CSS px wide, as
/// tall as the page up to `max_height`). Scripts are not run. Used for checks
/// that must not take over the screen.
/// `find` highlights its matches like the find-on-page bar (for checks).
/// Runs a page's scripts without a window (`--js`): load events, then
/// same-origin requests and timers due within the first second, then restyles.
fn run_scripts_headless(
    page: sinter_render::Page,
    url: &str,
    scripts: &sinter_js::PageScripts,
    viewport: (f32, f32),
    fonts: &Rc<Fonts>,
    options: &JsOptions,
) -> (sinter_render::Page, media::Players, sinter_js::Realm) {
    let profile = options.profile.as_deref();
    let before = page.layout(viewport.0, &**fonts);
    let measurer = Some(browser::Measurer(fonts.clone()));
    let mut realm = sinter_js::Realm::new(sinter_js::RealmOptions {
        url: url.to_owned(),
        user_agent: crate::loader::user_agent().to_owned(),
        viewport,
    });
    if profile.is_some() {
        realm.enable_profile();
    }
    realm.set_media_support(media::support);
    realm.set_layout(
        before.boxes.clone(),
        (0.0, 0.0),
        (viewport.0, before.height),
    );
    let begin = Instant::now();
    let mut lent = Some(page);
    browser::enter(&mut lent, &mut realm, measurer.as_ref(), |realm, doc| {
        realm.run_page_scripts(doc, scripts);
        realm.document_loaded(doc);
    });
    // Settle the page as the window would, in real time: start the requests of scripts,
    // run timers as they come due, then restyle and lay out. The page is done when it
    // has nothing to do for `window`, or when it only polls: no DOM change, request or
    // media for `quiet`, with little script time. Pages that never do either are capped.
    use std::time::Duration;
    enum Answer {
        Fetched(u32, std::result::Result<sinter_js::FetchResponse, String>),
        Media(media::MediaMsg),
        Resource(Resource),
    }
    let origin = browser::origin_of(url);
    let mut images = std::collections::HashSet::new();
    let mut images_changed = false;
    let window = Duration::from_millis(250);
    let quiet = Duration::from_secs(2);
    let end = Instant::now() + Duration::from_secs(45);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut update = Duration::ZERO;
    let mut changed = Instant::now();
    let mut busy = Duration::ZERO;
    let mut fetching = 0u32;
    // Media: wait for the first picture, then let started playback run a moment.
    const MEDIA_LOAD: Duration = Duration::from_secs(10);
    const MEDIA_PLAY: Duration = Duration::from_millis(500);
    let mut players = media::Players::default();
    let mut loading = 0u32;
    let mut seeking = std::collections::HashSet::new();
    let mut playing_until = None;
    loop {
        if Instant::now() >= end {
            eprintln!("sinter: the page was still busy after 45 s");
            break;
        }
        for cmd in realm.take_media() {
            changed = Instant::now();
            match cmd.op {
                sinter_js::MediaOp::Load { .. } => loading += 1,
                sinter_js::MediaOp::Seek(_) => {
                    seeking.insert(cmd.node);
                }
                sinter_js::MediaOp::Play => playing_until = Some(Instant::now() + MEDIA_PLAY),
                _ => {}
            }
            let tx = tx.clone();
            players.command(0, url, cmd, move |msg| drop(tx.send(Answer::Media(msg))));
        }
        for req in realm.take_fetches() {
            changed = Instant::now();
            fetching += 1;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = crate::loader::script_fetch(&req);
                let _ = tx.send(Answer::Fetched(req.id, result));
            });
        }
        let start = Instant::now();
        // The sizes of images matter once all are there; one layout does for them.
        let resized = fetching == 0 && std::mem::take(&mut images_changed);
        if let Some(page) = lent.as_mut()
            && (page.refresh() || resized)
        {
            let list = page.layout(viewport.0, &**fonts);
            realm.set_layout(list.boxes.clone(), (0.0, 0.0), (viewport.0, list.height));
            update = start.elapsed();
            changed = Instant::now();
            busy = Duration::ZERO;
        }
        if let Some(page) = lent.as_mut() {
            let mut wanted = wanted_resources(page, realm.take_image_requests());
            wanted.retain(|w| match w {
                Wanted::Image(i) => images.insert(i.key.clone()),
                Wanted::Font(_) => true,
            });
            fetching += u32::try_from(wanted.len()).unwrap_or(u32::MAX);
            let tx = tx.clone();
            fetch_resources(wanted, &origin, move |r| drop(tx.send(Answer::Resource(r))));
        }
        // Wait for whatever comes first, a timer or an answer.
        let next = realm
            .next_timer()
            .map(|t| t.saturating_duration_since(Instant::now()));
        let polling = changed.elapsed() >= quiet && busy < changed.elapsed() / 2;
        let answer = if next.is_some_and(|t| t.is_zero()) && !polling {
            rx.try_recv().ok()
        } else {
            let playing = playing_until.is_some_and(|t| Instant::now() < t);
            let media = loading > 0 || !seeking.is_empty();
            let soon = next.filter(|t| *t <= window && !polling);
            if soon.is_none() && !media && !playing && fetching == 0 {
                break;
            }
            let wait = soon.unwrap_or(if media { MEDIA_LOAD } else { window });
            let answer = rx.recv_timeout(wait).ok();
            if answer.is_none() && soon.is_none() && media {
                eprintln!("[media] no answer in {wait:?}");
                loading = 0;
                seeking.clear();
            }
            answer
        };
        let start = Instant::now();
        match answer {
            Some(Answer::Fetched(id, result)) => {
                fetching -= 1;
                changed = Instant::now();
                browser::enter(&mut lent, &mut realm, measurer.as_ref(), |realm, doc| {
                    realm.finish_fetch(doc, id, result);
                });
            }
            Some(Answer::Resource(what)) => {
                fetching -= 1;
                changed = Instant::now();
                match what {
                    Resource::Image(key, image) => {
                        images.remove(&key);
                        let measurer = measurer.as_ref();
                        images_changed |= browser::deliver_image(
                            &mut lent,
                            Some(&mut realm),
                            measurer,
                            &key,
                            image,
                        );
                    }
                    Resource::Font(url, font) => {
                        if let Some(page) = lent.as_mut() {
                            page.set_font(&url, font);
                        }
                    }
                }
            }
            Some(Answer::Media(msg)) => {
                use sinter_media::player::PlayerEvent;
                changed = Instant::now();
                if matches!(msg.event, PlayerEvent::Ready | PlayerEvent::Failed(_)) {
                    loading = loading.saturating_sub(1);
                }
                if matches!(msg.event, PlayerEvent::Seeked(_) | PlayerEvent::Broken(_)) {
                    seeking.remove(&msg.node);
                }
                let (node, load) = (msg.node, msg.load);
                if let Some(reaction) = players.event(msg) {
                    if reaction.repaint
                        && let Some(frame) = players.shown(0, node)
                    {
                        let frame = browser::picture(frame.image.0, true);
                        realm.set_video_frame(node, load, Some(frame));
                    }
                    if reaction.size.is_some()
                        && let Some(page) = lent.as_mut()
                    {
                        page.set_video_size(node, reaction.size);
                    }
                    if let Some(ev) = reaction.script {
                        browser::enter(&mut lent, &mut realm, measurer.as_ref(), |realm, doc| {
                            realm.media_event(doc, node, load, ev);
                        });
                    }
                }
            }
            None => {}
        }
        browser::enter(&mut lent, &mut realm, measurer.as_ref(), |realm, doc| {
            realm.run_due_timers(doc, browser::timer_slice(update));
        });
        busy += start.elapsed();
    }
    let last = changed.duration_since(begin);
    eprintln!(
        "sinter: last change {:.1} s after scripts started",
        last.as_secs_f32()
    );
    if let (Some(path), Some(json)) = (profile, realm.take_profile())
        && let Err(e) = std::fs::write(path, json)
    {
        eprintln!("sinter: {}: {e}", path.display());
    }
    let mut page = lent.unwrap_or_else(|| sinter_render::Page::new(""));
    if let Some(path) = &options.dom {
        let doc = page.document_mut();
        let html = doc.inner_html(sinter_dom::NodeId::ROOT);
        if let Err(e) = std::fs::write(path, html) {
            eprintln!("sinter: {}: {e}", path.display());
        }
    }
    page.refresh();
    (page, players, realm)
}

/// Options for running scripts in a headless render (`--js`).
#[derive(Debug, Default)]
pub struct JsOptions {
    /// Where to write the script profile (`--js-profile`).
    pub profile: Option<std::path::PathBuf>,
    /// Where to write the document as HTML once scripts ran (`--js-dom`).
    pub dom: Option<std::path::PathBuf>,
}

pub fn screenshot(
    url: &str,
    out: &std::path::Path,
    width: f32,
    max_height: f32,
    find: Option<&str>,
    scroll: Option<f32>,
    js: Option<JsOptions>,
) -> Result<()> {
    use windows::Win32::Graphics::Direct2D::D2D1_RENDER_TARGET_PROPERTIES;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };

    let settings_path = settings::Settings::default_path();
    let saved = settings_path
        .as_deref()
        .map_or_else(settings::Settings::default, settings::Settings::load);
    let icons = settings_path
        .as_deref()
        .and_then(settings::Settings::icons_dir);
    let built_in = |html: &str| crate::loader::Loaded {
        location: url.to_owned(),
        page: sinter_render::Page::new(html),
        diag: None,
        scripts: sinter_js::PageScripts::default(),
    };
    let loaded = match url {
        // Built-in pages, from the saved settings (seed 0 when random).
        settings::START_PAGE | settings::START_CUSTOMIZE => {
            built_in(&saved.start_page(url == settings::START_CUSTOMIZE, 0, icons.as_deref()))
        }
        settings::SETTINGS_PAGE => built_in(&saved.settings_page("")),
        _ => crate::loader::load(url, None),
    };
    let mut page = loaded.page;
    page.set_base_url(&loaded.location);
    let origin = browser::origin_of(&loaded.location);
    load_resources(&mut page, &origin);
    // SAFETY: COM initialization and factory creation on this thread; every COM
    // object below lives until the end of this block.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let fonts = Rc::new(Fonts::new()?);
        fonts.set_page_fonts(&page);
        // With `scroll`, render one 800 px viewport scrolled to that position
        // (fixed and sticky boxes placed as in a window); else the whole page.
        const WINDOW_H: f32 = 800.0;
        page.set_viewport(
            width,
            if scroll.is_some() {
                WINDOW_H
            } else {
                max_height
            },
        );
        let mut players = media::Players::default();
        let mut realm = None;
        if let Some(js) = js {
            let height = if scroll.is_some() { WINDOW_H } else { 800.0 };
            let ran = run_scripts_headless(
                page,
                &loaded.location,
                &loaded.scripts,
                (width, height),
                &fonts,
                &js,
            );
            (page, players, realm) = (ran.0, ran.1, Some(ran.2));
            // Scripts add images of their own.
            load_resources(&mut page, &origin);
            fonts.set_page_fonts(&page);
        }
        let list = page.layout(width, &*fonts);
        let scroll_y = scroll.map_or(0.0, |s| s.clamp(0.0, (list.height - WINDOW_H).max(0.0)));
        let height = if scroll.is_some() {
            WINDOW_H
        } else {
            list.height.clamp(1.0, max_height).ceil()
        };
        let (w, h) = (width.ceil() as u32, height as u32);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap =
            wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let target = d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
        let stroke = d2d.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES::default(), None)?;
        let theme = Theme::load(saved.appearance)?;
        let colors = ContentColors::for_page(Some(&page), &theme);
        let brush = target.CreateSolidColorBrush(&theme.foreground, None)?;
        let bitmaps: BitmapCache = RefCell::new(HashMap::new());
        let canvas_bitmaps = CanvasBitmaps::default();
        target.BeginDraw();
        target.Clear(Some(&colors.canvas.unwrap_or(theme.background)));
        let p = Painter {
            target: &target,
            brush: &brush,
            stroke: &stroke,
            fonts: &fonts,
        };
        let painted = App::paint_page_items(
            &theme,
            &bitmaps,
            &p,
            &list,
            &colors,
            &sinter_render::View {
                scroll_y,
                height,
                scrolls: None,
            },
            &Live {
                video: &|n| {
                    let state = realm.as_ref().map(|r| r.media_state(n));
                    let sound = players.has_sound(0, n);
                    MediaView::untouched(&page, n, players.shown(0, n), sound, state)
                },
                bitmaps: &canvas_bitmaps,
                frame: &|n| realm.as_ref()?.canvas_frame(n),
            },
        );
        if let Some(query) = find {
            let index = sinter_render::text_index::TextIndex::new(&list);
            for m in index.find(query) {
                for r in index.rects(m, &*fonts) {
                    p.fill(
                        R::new(r.x, r.y - scroll_y, r.width, r.height),
                        2.0,
                        D2D1_COLOR_F {
                            r: 1.0,
                            g: 0.85,
                            b: 0.0,
                            a: 0.4,
                        },
                    );
                }
            }
        }
        target.EndDraw(None, None)?;
        painted?;
        save_png(&wic, &bitmap, (w, h), out)?;
    }
    Ok(())
}

fn save_png(
    wic: &IWICImagingFactory,
    bitmap: &IWICBitmap,
    (w, h): (u32, u32),
    out: &std::path::Path,
) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{E_FAIL, GENERIC_WRITE};
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA, WICBitmapEncoderNoCache,
    };
    // SAFETY: COM calls on live objects, with pointers to locals that outlive them.
    unsafe {
        let stream = wic.CreateStream()?;
        let path: Vec<u16> = out.as_os_str().encode_wide().chain([0]).collect();
        stream.InitializeFromFilename(PCWSTR(path.as_ptr()), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        frame.Initialize(None)?;
        frame.SetSize(w, h)?;
        let mut format = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(bitmap, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

struct Painter<'a> {
    target: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    stroke: &'a ID2D1StrokeStyle,
    fonts: &'a Fonts,
}

fn d2d_rect(r: R) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

impl Painter<'_> {
    fn fill(&self, r: R, radius: f32, color: D2D1_COLOR_F) {
        // SAFETY: live render target and brush; arguments are plain values.
        unsafe {
            self.brush.SetColor(&color);
            if radius > 0.0 {
                self.target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: d2d_rect(r),
                        radiusX: radius,
                        radiusY: radius,
                    },
                    self.brush,
                );
            } else {
                self.target.FillRectangle(&d2d_rect(r), self.brush);
            }
        }
    }

    /// Fills `r` with a CSS linear gradient (`angle` in degrees, 0 = to top).
    fn fill_gradient(
        &self,
        r: R,
        radius: f32,
        angle: f32,
        stops: &[(D2D1_COLOR_F, f32)],
    ) -> Result<()> {
        use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
        use windows::Win32::Graphics::Direct2D::{
            D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        };
        let stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(color, position)| D2D1_GRADIENT_STOP {
                position: *position,
                color: *color,
            })
            .collect();
        // CSS Images 3 §3.1.1: the gradient line passes through the centre and
        // is long enough that the corners get the first and last colors.
        let (s, c) = angle.to_radians().sin_cos();
        let half = ((r.w * s).abs() + (r.h * c).abs()) / 2.0;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: cx - s * half,
                Y: cy + c * half,
            },
            endPoint: Vector2 {
                X: cx + s * half,
                Y: cy - c * half,
            },
        };
        // SAFETY: live render target; `stops` and `props` are locals that outlive the calls.
        unsafe {
            let collection = self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let brush = self
                .target
                .CreateLinearGradientBrush(&props, None, &collection)?;
            if radius > 0.0 {
                self.target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: d2d_rect(r),
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &brush,
                );
            } else {
                self.target.FillRectangle(&d2d_rect(r), &brush);
            }
        }
        Ok(())
    }

    /// Draws `image` scaled into `dst`.
    fn image(&self, bitmaps: &BitmapCache, image: &sinter_render::ImageRef, dst: R) -> Result<()> {
        self.bitmap(&App::bitmap(bitmaps, self.target, &image.0)?, dst);
        Ok(())
    }

    /// Draws a bitmap of this target scaled into `dst`.
    fn bitmap(&self, bmp: &ID2D1Bitmap, dst: R) {
        // SAFETY: `bmp` was created by this render target; the rectangle is a local.
        unsafe {
            self.target.DrawBitmap(
                bmp,
                Some(&d2d_rect(dst)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    fn stroke_rect(&self, r: R, radius: f32, color: D2D1_COLOR_F) {
        self.stroke_rect_w(
            R::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0),
            radius,
            color,
            1.0,
        );
    }

    fn stroke_rect_w(&self, r: R, radius: f32, color: D2D1_COLOR_F, width: f32) {
        // SAFETY: live render target and brush; arguments are plain values.
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: d2d_rect(r),
                    radiusX: radius,
                    radiusY: radius,
                },
                self.brush,
                width,
                None,
            );
        }
    }

    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: D2D1_COLOR_F) {
        // SAFETY: live render target, brush and stroke style.
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawLine(
                Vector2 { X: x0, Y: y0 },
                Vector2 { X: x1, Y: y1 },
                self.brush,
                width,
                self.stroke,
            );
        }
    }

    fn circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        // SAFETY: live render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                self.brush,
            );
        }
    }

    fn circle_outline(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        // SAFETY: live render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                self.brush,
                0.5,
                None,
            );
        }
    }

    fn text(
        &self,
        s: &str,
        r: R,
        family: &'static str,
        font: FontSpec,
        color: D2D1_COLOR_F,
        center: bool,
    ) -> Result<()> {
        let format = if family.is_empty() {
            self.fonts.page_format(font)?
        } else {
            self.fonts.format(family, font)?
        };
        let wide: Vec<u16> = s.encode_utf16().collect();
        // SAFETY: live COM objects; `wide` and the rect outlive the call.
        unsafe {
            format.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            })?;
            self.brush.SetColor(&color);
            self.target.DrawText(
                &wide,
                &format,
                &d2d_rect(r),
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        }
        Ok(())
    }

    /// Starts clipping to `r`; every call needs a matching [`Painter::pop_clip`].
    fn push_clip(&self, r: R) {
        // SAFETY: the caller balances this push with `pop_clip` on the same live target.
        unsafe {
            self.target
                .PushAxisAlignedClip(&d2d_rect(r), D2D1_ANTIALIAS_MODE_ALIASED)
        };
    }

    fn pop_clip(&self) {
        // SAFETY: only called to match an earlier `push_clip` on this target.
        unsafe { self.target.PopAxisAlignedClip() };
    }

    /// Fills `dst` with `color` where `mask` is opaque.
    fn fill_mask(&self, mask: &ID2D1Bitmap, dst: &D2D_RECT_F, color: D2D1_COLOR_F) {
        // SAFETY: `mask` belongs to this live target, `dst` is a local; the
        // antialias mode, which the call requires to be aliased, is restored.
        unsafe {
            let mode = self.target.GetAntialiasMode();
            self.target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            self.brush.SetColor(&color);
            self.target.FillOpacityMask(
                mask,
                self.brush,
                D2D1_OPACITY_MASK_CONTENT_GRAPHICS,
                Some(dst),
                None,
            );
            self.target.SetAntialiasMode(mode);
        }
    }

    /// Starts a group painted with `opacity`; needs a matching [`Painter::close`].
    fn push_opacity(&self, opacity: f32) {
        let all = D2D_RECT_F {
            left: f32::MIN,
            top: f32::MIN,
            right: f32::MAX,
            bottom: f32::MAX,
        };
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: all,
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
            maskTransform: Matrix3x2::identity(),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        // SAFETY: `params` is a local without interfaces to release; without a layer
        // object Direct2D manages its own (Windows 8 and later). The caller balances
        // this push with `close`.
        unsafe { self.target.PushLayer(&params, None) };
    }

    /// Ends the innermost group (`true`) or clip (`false`).
    fn close(&self, group: Option<bool>) {
        match group {
            // SAFETY: only called to match an earlier `push_opacity` on this target.
            Some(true) => unsafe { self.target.PopLayer() },
            Some(false) => self.pop_clip(),
            None => {}
        }
    }

    fn clip(&self, r: R, f: impl FnOnce(&Self) -> Result<()>) -> Result<()> {
        // SAFETY: push/pop are balanced around `f` on a live render target.
        unsafe {
            self.target
                .PushAxisAlignedClip(&d2d_rect(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
        let res = f(self);
        // SAFETY: matches the push above.
        unsafe { self.target.PopAxisAlignedClip() };
        res
    }
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

/// Retrieves the `App` stored in the window's user data.
///
/// # Safety
/// `hwnd` must be a window created by [`run`], whose user data holds a pointer to
/// an `App` that outlives the message loop.
unsafe fn app_of<'a>(hwnd: HWND) -> Option<&'a mut App> {
    // SAFETY: per the function contract the stored pointer is either null or a
    // valid `*mut App`; messages are dispatched on one thread, so no aliasing.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App).as_mut() }
}

fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    (
        i32::from((lparam.0 & 0xFFFF) as u16 as i16),
        i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16),
    )
}

/// Resize border thickness in physical pixels.
///
/// # Safety
/// `hwnd` must be a live window.
unsafe fn frame_thickness(hwnd: HWND) -> i32 {
    // SAFETY: plain metric queries for a live window's DPI.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system on the UI thread for our window class; the
    // user-data pointer is installed in WM_NCCREATE before any other access, and
    // lparam payloads are interpreted per each message's documented contract.
    unsafe {
        match msg {
            WM_NCCREATE => {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            // Remove the caption: the client area extends to the top edge, keeping the
            // standard side/bottom resize borders.
            WM_NCCALCSIZE if wparam.0 != 0 => {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let top = params.rgrc[0].top;
                let r = DefWindowProcW(hwnd, msg, wparam, lparam);
                params.rgrc[0].top = top;
                if IsZoomed(hwnd).as_bool() {
                    params.rgrc[0].top += frame_thickness(hwnd);
                }
                r
            }
            WM_NCHITTEST => {
                let def = DefWindowProcW(hwnd, msg, wparam, lparam);
                if def.0 != HTCLIENT {
                    return def;
                }
                let Some(app) = app_of(hwnd) else { return def };
                if app.is_full_screen() {
                    return def;
                }
                let (sx, sy) = lparam_point(lparam);
                let mut pt = POINT { x: sx, y: sy };
                let _ = ScreenToClient(hwnd, &mut pt);
                let s = app.scale();
                if !IsZoomed(hwnd).as_bool() && pt.y < frame_thickness(hwnd) {
                    let (w, _) = app.client_size();
                    let x = pt.x as f32 / s;
                    return LRESULT(if x < 16.0 {
                        HTTOPLEFT
                    } else if x > w - 16.0 {
                        HTTOPRIGHT
                    } else {
                        HTTOP
                    });
                }
                if app.chrome().hit(pt.x as f32 / s, pt.y as f32 / s) == Hit::Caption {
                    return LRESULT(HTCAPTION);
                }
                def
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                if let Some(app) = app_of(hwnd)
                    && let Err(e) = app.paint()
                {
                    eprintln!("paint failed: {e}");
                }
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_SIZE => {
                if let Some(app) = app_of(hwnd)
                    && let Some(t) = &app.target
                {
                    let size = D2D_SIZE_U {
                        width: (lparam.0 & 0xFFFF) as u32,
                        height: ((lparam.0 >> 16) & 0xFFFF) as u32,
                    };
                    if t.Resize(&size).is_err() {
                        app.target = None;
                    }
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if let Some(app) = app_of(hwnd) {
                    app.target = None;
                    app.cache = None;
                }
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                if let Some(app) = app_of(hwnd) {
                    app.load_theme();
                    app.reduce_motion = reduce_motion_enabled();
                    app.invalidate();
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_ACTIVATE => {
                if let Some(app) = app_of(hwnd) {
                    app.window_active = (wparam.0 & 0xFFFF) != 0;
                    app.invalidate();
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                if let Some(app) = app_of(hwnd) {
                    let (x, y) = lparam_point(lparam);
                    let s = app.scale();
                    let down = wparam.0 & 0x0001 != 0;
                    let dragged = app.media_move(x as f32 / s, y as f32 / s, down);
                    if dragged || app.is_full_screen() {
                        return LRESULT(0);
                    }
                    app.mouse_move(x as f32 / s, y as f32 / s);
                    // MK_LBUTTON: extend a selection being dragged.
                    if app.selecting && wparam.0 & 0x0001 != 0 {
                        app.extend_selection(x as f32 / s, y as f32 / s);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if let Some(app) = app_of(hwnd) {
                    app.tracking_mouse = false;
                    app.media_leave();
                    app.hover = Hit::None;
                    app.hover_link = None;
                    app.page_hover = None;
                    app.page_pressed = None;
                    app.update_interaction();
                    app.invalidate();
                }
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) == HTCLIENT => {
                let Some(app) = app_of(hwnd) else {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                };
                let id = match app.hover {
                    Hit::Field => IDC_IBEAM,
                    Hit::Content if app.hover_link.is_some() => IDC_HAND,
                    h if h.is_button() => IDC_HAND,
                    _ => IDC_ARROW,
                };
                if let Ok(cursor) = LoadCursorW(None, id) {
                    SetCursor(Some(cursor));
                }
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                if let Some(app) = app_of(hwnd) {
                    let (x, y) = lparam_point(lparam);
                    let s = app.scale();
                    let (x, y) = (x as f32 / s, y as f32 / s);
                    if !app.popover && app.media_down(x, y) {
                        return LRESULT(0);
                    }
                    let chrome = app.chrome();
                    if chrome.hit(x, y) == Hit::Content {
                        app.begin_selection(&chrome, x, y);
                        app.page_pressed = app.element_at(&chrome, x, y);
                        app.update_interaction();
                        app.ensure_layout();
                    }
                    app.click(x, y);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(app) = app_of(hwnd) {
                    app.media_up();
                    app.end_selection();
                    if app.page_pressed.take().is_some() {
                        app.update_interaction();
                    }
                }
                LRESULT(0)
            }
            WM_MBUTTONDOWN => {
                if let Some(app) = app_of(hwnd) {
                    let (x, y) = lparam_point(lparam);
                    let s = app.scale();
                    if let Hit::Tab(i) | Hit::CloseTab(i) =
                        app.chrome().hit(x as f32 / s, y as f32 / s)
                    {
                        app.close_tab(i);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = f32::from(((wparam.0 >> 16) & 0xFFFF) as u16 as i16);
                // MK_CONTROL: Ctrl held, or a precision-touchpad pinch.
                let ctrl = wparam.0 & 0x0008 != 0 || GetKeyState(i32::from(VK_CONTROL.0)) < 0;
                if let Some(app) = app_of(hwnd) {
                    if ctrl {
                        // Wheel messages carry screen coordinates.
                        let mut pt = POINT {
                            x: i32::from((lparam.0 & 0xFFFF) as u16 as i16),
                            y: i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16),
                        };
                        // SAFETY: `hwnd` is live and `pt` is a local.
                        let _ = ScreenToClient(hwnd, &mut pt);
                        app.wheel_zoom(delta, pt.y as f32 / app.scale());
                    } else {
                        // Whole notches come from a mouse wheel and animate;
                        // touchpads already send fine-grained deltas.
                        let px = -delta / 120.0 * LINE_SCROLL * 1.5 / app.browser.zoom();
                        let mut pt = POINT {
                            x: i32::from((lparam.0 & 0xFFFF) as u16 as i16),
                            y: i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16),
                        };
                        // SAFETY: `hwnd` is live and `pt` is a local.
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let s = app.scale();
                        if !app.scroll_element(pt.x as f32 / s, pt.y as f32 / s, px) {
                            app.scroll_by(px, delta % 120.0 == 0.0);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(app) = app_of(hwnd)
                    && let Some(c) = char::from_u32(wparam.0 as u32)
                    && !c.is_control()
                {
                    if app.field_focused {
                        app.field.insert(&c.to_string());
                        if app.find_mode {
                            app.update_find();
                        }
                        app.invalidate();
                    } else if app.form_focus.is_some() {
                        app.form_char(c);
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if let Some(app) = app_of(hwnd)
                    && app.key_down(wparam.0 as u16)
                {
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SYSKEYDOWN => {
                if let Some(app) = app_of(hwnd) {
                    match wparam.0 as u16 {
                        k if k == VK_LEFT.0 => {
                            app.back();
                            return LRESULT(0);
                        }
                        k if k == VK_RIGHT.0 => {
                            app.forward();
                            return LRESULT(0);
                        }
                        _ => {}
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_TIMER => {
                if let Some(app) = app_of(hwnd) {
                    if wparam.0 == JS_TIMER {
                        app.on_js_timer();
                    } else if wparam.0 == SCROLL_TIMER {
                        app.scroll_tick();
                    } else if wparam.0 == TAB_TIMER {
                        if !app.tab_strip.is_moving() {
                            let _ = KillTimer(Some(hwnd), TAB_TIMER);
                        }
                        app.invalidate();
                    } else if wparam.0 == media_ui::CONTROLS_TIMER {
                        app.media_timer();
                    } else if wparam.0 == NOTE_TIMER {
                        let _ = KillTimer(Some(hwnd), NOTE_TIMER);
                        app.note = None;
                        app.invalidate();
                    } else {
                        app.animation_tick = app.animation_tick.wrapping_add(1);
                        app.invalidate();
                    }
                }
                LRESULT(0)
            }
            WM_APP_LOADED => {
                let msg = Box::from_raw(lparam.0 as *mut LoadedMsg);
                if let Some(app) = app_of(hwnd) {
                    app.on_loaded(*msg);
                }
                LRESULT(0)
            }
            WM_APP_IMAGE => {
                let msg = Box::from_raw(lparam.0 as *mut ImageMsg);
                if let Some(app) = app_of(hwnd) {
                    app.on_image(*msg);
                }
                LRESULT(0)
            }
            WM_APP_MEDIA => {
                let msg = Box::from_raw(lparam.0 as *mut media::MediaMsg);
                if let Some(app) = app_of(hwnd) {
                    app.on_media(*msg);
                }
                LRESULT(0)
            }
            WM_APP_FETCHED => {
                let msg = Box::from_raw(lparam.0 as *mut FetchedMsg);
                if let Some(app) = app_of(hwnd) {
                    app.on_fetched(*msg);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                crate::loader::save_cookies();
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Opens the main window on `start_url` and runs the message loop until it closes.
pub fn run(
    start_url: String,
    settings: Settings,
    settings_path: Option<std::path::PathBuf>,
    overrides: String,
) -> Result<()> {
    let (browser, first_load) = Browser::new(start_url);
    let mut app = create(browser, settings, settings_path, overrides, WS_VISIBLE)?;
    app.start_load(first_load);
    // SAFETY: a standard message loop. `app` lives until it exits, which is strictly
    // after the window (and thus every wndproc call) is destroyed.
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Creates the window and its state, which must outlive the window. Without
/// `WS_VISIBLE` in `style` the window stays hidden.
fn create(
    browser: Browser,
    settings: Settings,
    settings_path: Option<std::path::PathBuf>,
    overrides: String,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
) -> Result<Box<App>> {
    // SAFETY: Win32/COM initialization and window creation on this thread. The window
    // keeps a pointer to the boxed `app`, whose address does not change.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let stroke = d2d.CreateStrokeStyle(
            &D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            },
            None,
        )?;
        let mut app = Box::new(App {
            hwnd: HWND::default(),
            browser,
            field: TextField::default(),
            field_focused: false,
            sidebar: false,
            popover: false,
            hover: Hit::None,
            hover_link: None,
            tracking_mouse: false,
            window_active: true,
            reduce_motion: reduce_motion_enabled(),
            animation_tick: 0,
            smooth: None,
            theme: Theme::load(settings.appearance)?,
            settings,
            settings_path,
            overrides,
            note: None,
            d2d,
            stroke,
            fonts: Rc::new(Fonts::new()?),
            tab_strip: TabStrip::default(),
            target: None,
            cache: None,
            bitmaps: RefCell::new(HashMap::new()),
            canvas_bitmaps: RefCell::default(),
            players: media::Players::audible(),
            media: MediaUi::default(),
            viewport_h: 0.0,
            form_focus: None,
            page_hover: None,
            page_pressed: None,
            js_update: std::time::Duration::ZERO,
            form_dirty: false,
            element_scroll: HashMap::new(),
            text_index: None,
            cache_gen: 0,
            selection: None,
            selecting: false,
            find_mode: false,
            find_matches: Vec::new(),
            find_current: 0,
        });

        let instance = GetModuleHandleW(None)?;
        let class = w!("sinter.MainWindow");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            // The icon build.rs embeds; Windows picks the small size from the same group.
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(ICON_RESOURCE as *const u16))
                .unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            // Tests create several windows in one process.
            let e = windows::core::Error::from_thread();
            if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Sinter"),
            // No WS_SYSMENU: otherwise DWM paints its own caption buttons over the
            // extended frame. The traffic lights replace them.
            (WS_OVERLAPPEDWINDOW & !WS_SYSMENU) | style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            None,
            None,
            Some(instance.into()),
            Some(std::ptr::from_mut(&mut *app).cast::<c_void>()),
        )?;
        app.hwnd = hwnd;
        app.apply_window_theme();
        // Re-run WM_NCCALCSIZE now that the custom frame handler is active.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        Ok(app)
    }
}

#[cfg(test)]
mod tab_tests;
