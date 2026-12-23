//! Tabs and clicks in the real window, never shown, driven by the messages Windows sends.

use std::path::Path;

use windows::Win32::Graphics::Direct2D::D2D1_RENDER_TARGET_PROPERTIES;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, SendMessageW};

use super::*;
use crate::settings::Appearance;

fn click(app: &App, (x, y): (f32, f32)) {
    let s = app.scale();
    let at = LPARAM(((y * s) as isize) << 16 | (x * s) as isize);
    for (msg, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
        // SAFETY: the window belongs to this thread and `app` outlives it.
        unsafe { SendMessageW(app.hwnd, msg, Some(WPARAM(buttons)), Some(at)) };
    }
}

/// Writes what the window would show to `out`.
fn picture(app: &mut App, out: &Path) -> Result<()> {
    let ((w, h), s) = (app.client_size(), app.scale());
    let size = ((w * s) as u32, (h * s) as u32);
    // SAFETY: COM calls on objects created here, with initialized structures.
    let (wic, bitmap, target) = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = wic.CreateBitmap(
            size.0,
            size.1,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0 * s,
            dpiY: 96.0 * s,
            ..Default::default()
        };
        let target = app.d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
        (wic, bitmap, target)
    };
    // Bitmaps belong to the target they were made for. Mica is not there to show through.
    app.bitmaps.borrow_mut().clear();
    let backdrop = mix(app.theme.background, app.theme.foreground, 0.05);
    let result = app.draw(&target, backdrop);
    app.bitmaps.borrow_mut().clear();
    result?;
    save_png(&wic, &bitmap, size, out)
}

/// Paints until the tabs have reached their places.
fn settle(app: &mut App) {
    let end = Instant::now() + std::time::Duration::from_secs(10);
    app.paint().unwrap();
    while app.tab_strip.is_moving() {
        assert!(Instant::now() < end, "still moving");
        std::thread::sleep(std::time::Duration::from_millis(8));
        app.paint().unwrap();
    }
}

/// With `SINTER_PICTURES` set to a folder, also saves pictures of the movement there.
#[test]
fn tabs_move_when_one_opens_or_closes() {
    let mut app = window("<title>First page</title><p>Hello</p>");
    app.reduce_motion = false;
    settle(&mut app);
    let pictures = std::env::var_os("SINTER_PICTURES");
    let run = |app: &mut App, name: &str| {
        let (start, mut frames) = (Instant::now(), 0);
        app.paint().unwrap();
        assert!(app.tab_strip.is_moving(), "{name}");
        while app.tab_strip.is_moving() {
            assert!(start.elapsed().as_secs() < 10, "{name}: still moving");
            std::thread::sleep(std::time::Duration::from_millis(16));
            app.paint().unwrap();
            if let Some(dir) = &pictures {
                let file = Path::new(dir).join(format!("move-{name}-{frames:02}.png"));
                picture(app, &file).unwrap();
            }
            frames += 1;
        }
        assert!(frames > 2, "{name}: {frames} frames");
        println!("{name}: {frames} frames in {:?}", start.elapsed());
    };
    click(&app, app.chrome().new_tab.center());
    run(&mut app, "open");
    click(&app, app.chrome().new_tab.center());
    run(&mut app, "open-third");
    click(&app, app.chrome().tabs[1].close.center());
    run(&mut app, "close-middle");
    click(&app, app.chrome().tabs[1].close.center());
    run(&mut app, "close");
    assert_eq!(app.tab_strip.tabs().len(), 1);

    app.reduce_motion = true;
    click(&app, app.chrome().new_tab.center());
    app.paint().unwrap();
    assert!(!app.tab_strip.is_moving(), "reduced motion");
    // SAFETY: the window was created by this thread; `app` is dropped after it.
    unsafe { DestroyWindow(app.hwnd) }.unwrap();
}

/// A window that shows `html` at `https://one.example/`.
fn window(html: &str) -> Box<App> {
    let (browser, load) = Browser::new("https://one.example/".to_owned());
    let settings = Settings::default();
    let mut app = create(browser, settings, None, String::new(), Default::default()).unwrap();
    app.on_loaded(LoadedMsg {
        id: load.id,
        location: load.url,
        page: sinter_render::Page::new(html),
        diag: None,
        scripts: sinter_js::PageScripts::default(),
    });
    app.paint().unwrap();
    app
}

/// Pressing the button restyles such a page before the click is handled.
#[test]
fn links_work_on_pages_with_active_styles() {
    let app = window(
        "<style>body { margin: 0 } a { display: block; height: 40px } a:active { color: red }
         </style><a href=/next>next</a>",
    );
    let c = app.chrome().content;
    click(&app, (c.x + 10.0, c.y + 10.0));
    assert_eq!(app.browser.tab().url(), "https://one.example/next");
    // SAFETY: the window was created by this thread; `app` is dropped after it.
    unsafe { DestroyWindow(app.hwnd) }.unwrap();
}

/// With `SINTER_PICTURES` set to a folder, also saves pictures of the window there.
#[test]
fn other_tabs_stay_visible_and_every_tab_closes() {
    let pictures = std::env::var_os("SINTER_PICTURES");
    for (scheme, appearance) in [("light", Appearance::Light), ("dark", Appearance::Dark)] {
        let shot = |app: &mut App, name: &str| {
            settle(app);
            if let Some(dir) = &pictures {
                let file = Path::new(dir).join(format!("tabs-{scheme}-{name}.png"));
                picture(app, &file).unwrap();
            }
        };
        let settings = Settings {
            appearance,
            ..Settings::default()
        };
        let (browser, _) = Browser::new("https://one.example/".to_owned());
        let mut app = create(browser, settings, None, String::new(), Default::default()).unwrap();
        shot(&mut app, "1");
        assert_eq!(app.chrome().tabs[0].close.w, 0.0, "the only tab");

        // A new tab has the field focused, and the first tab is still there.
        click(&app, app.chrome().new_tab.center());
        assert!(app.field_focused);
        let slots = app.chrome().tabs;
        assert_eq!((slots.len(), app.browser.active), (2, 1));
        shot(&mut app, "2");

        // Switch to it without closing anything.
        let first = slots[0].rect;
        click(&app, (first.right() - 20.0, first.center().1));
        assert_eq!((app.browser.tabs.len(), app.browser.active), (2, 0));

        // Close the tab in front, then others until one is left.
        click(&app, app.chrome().new_tab.center());
        shot(&mut app, "3");
        click(&app, app.chrome().tabs[2].close.center());
        assert_eq!((app.browser.tabs.len(), app.browser.active), (2, 1));
        click(&app, app.chrome().tabs[0].close.center());
        assert_eq!((app.browser.tabs.len(), app.browser.active), (1, 0));
        assert_eq!(app.browser.tab().url(), browser::START_URL);

        for _ in 0..11 {
            click(&app, app.chrome().new_tab.center());
        }
        assert_eq!(app.chrome().tabs.len(), 12);
        shot(&mut app, "12");
        // SAFETY: the window was created by this thread; `app` is dropped after it.
        unsafe { DestroyWindow(app.hwnd) }.unwrap();
    }
}
