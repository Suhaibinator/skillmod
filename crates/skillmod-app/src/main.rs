//! The Skillmod desktop app.
//!
//! Usage: `skillmod-app [path]` — `path` is a repository to add and focus
//! (passed through by `skillmod app [path]`). Honors `SKILLMODCONFIG`,
//! `SKILLMODCACHE`, `SKILLMODSTATE`, and `HOME` like the CLI.

use std::path::PathBuf;

use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px,
    size,
};
use gpui_component::Root;
use skillmod_app::prefs::Prefs;
use skillmod_app::{AppOptions, Assets, SkillmodApp, layout};
use skillmod_core::Skillmod;

fn main() {
    let open_path = std::env::args_os().nth(1).map(PathBuf::from).map(|p| {
        if p.is_absolute() {
            p
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        }
    });
    let skillmod = match Skillmod::from_env() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("skillmod-app: {}", e.report().message);
            std::process::exit(1);
        }
    };

    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            skillmod_app::init(cx);
            // The last window frame, clamped to the screen it opens on.
            let saved = Prefs::load(&skillmod.dirs().state).window;
            let bounds = saved
                .and_then(|frame| {
                    let displays = cx.displays();
                    let on = displays
                        .iter()
                        .find(|d| {
                            d.bounds()
                                .contains(&point(px(frame[0] + 1.), px(frame[1] + 1.)))
                        })
                        .cloned()
                        .or_else(|| cx.primary_display())?;
                    let b = on.bounds();
                    let [x, y, w, h] = layout::clamp_window(
                        frame,
                        [
                            f32::from(b.origin.x),
                            f32::from(b.origin.y),
                            f32::from(b.size.width),
                            f32::from(b.size.height),
                        ],
                    );
                    Some(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
                })
                .unwrap_or_else(|| Bounds::centered(None, size(px(1280.), px(800.)), cx));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(layout::WINDOW_MIN.0), px(layout::WINDOW_MIN.1))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Skillmod".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| {
                    SkillmodApp::new(
                        skillmod,
                        AppOptions {
                            open_path,
                            no_background_polling: false,
                        },
                        window,
                        cx,
                    )
                });
                // Pane motions follow the system's Reduce motion setting.
                view.update(cx, |app, _| app.panes.follow_system_motion = true);
                let focus = view.read(cx).focus.clone();
                window.focus(&focus);
                cx.new(|cx| Root::new(view, window, cx))
            })
            .expect("failed to open the Skillmod window");
            cx.activate(true);
        });
}
