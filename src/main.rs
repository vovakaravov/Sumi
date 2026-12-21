mod config;
mod formats;
mod fountain;
mod instance;
use sumi_core::live_md;
mod markdown;
mod pdf_engine;
mod spreadsheet;
mod theme;
mod typst_engine;
mod ui;
mod vault;
mod watcher;

use gpui_kit::assets::AllAssets;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

type ActiveWindow = Rc<RefCell<Option<(AnyWindowHandle, Entity<ui::SumiApp>)>>>;
type GuardSlot = Rc<RefCell<Option<instance::InstanceGuard>>>;

fn linkify_vault_dir(
    dir: &std::path::Path,
    base: &std::path::Path,
    dry_run: bool,
    total_links: &mut usize,
    files_changed: &mut usize,
) -> anyhow::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if matches!(name, "node_modules" | "target") {
                continue;
            }
            linkify_vault_dir(&path, base, dry_run, total_links, files_changed)?;
            continue;
        }
        let is_mdx = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mdx"));
        let is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if !(is_md || is_mdx) {
            continue;
        }

        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (rewritten, converted) = sumi_core::live_md::linkify_markdown_document(&raw, is_mdx);
        if converted > 0 && rewritten != raw {
            let rel = path.strip_prefix(base).unwrap_or(&path);
            println!("{}: {} URL(s)", rel.display(), converted);
            if !dry_run {
                sumi_core::fs_util::atomic_write_string(&path, &rewritten)?;
            }
            *total_links += converted;
            *files_changed += 1;
        }
    }
    Ok(())
}

fn open_sumi_window(
    initial_targets: Vec<PathBuf>,
    new_note: bool,
    active_win: &ActiveWindow,
    guard_slot: &GuardSlot,
    cx: &mut App,
) {
    let bounds = Bounds::centered(None, size(px(1520.), px(940.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Sumi".into()),
            ..Default::default()
        }),
        app_id: Some("sumi".to_string()),
        ..Default::default()
    };

    let aw_close = active_win.clone();
    let guard_close = guard_slot.clone();
    let created_entity: Rc<RefCell<Option<Entity<ui::SumiApp>>>> = Rc::new(RefCell::new(None));
    let created_for_cb = created_entity.clone();

    let res = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("Sumi");
        let app = cx.new(|cx| ui::SumiApp::new(initial_targets.clone(), window, cx));
        if new_note {
            app.update(cx, |a, cx| a.open_external_targets(Vec::new(), true, window, cx));
        }

        let app_close = app.clone();
        let aw_c = aw_close.clone();
        let guard_c = guard_close.clone();
        window.on_window_should_close(cx, move |window, cx| {
            app_close.update(cx, |a, cx| {
                a.prepare_for_close(window, cx);
            });
            *aw_c.borrow_mut() = None;
            let _ = guard_c.borrow_mut().take();
            true
        });

        *created_for_cb.borrow_mut() = Some(app.clone());
        app
    });

    match res {
        Ok((handle, _)) => {
            if let Some(ent) = created_entity.borrow_mut().take() {
                *active_win.borrow_mut() = Some((handle, ent));
            }
        }
        Err(err) => {
            eprintln!("failed to open Sumi window: {err}");
        }
    }
}

fn show_or_open_window(
    targets: Vec<PathBuf>,
    new_note: bool,
    active_win: &ActiveWindow,
    guard_slot: &GuardSlot,
    cx: &mut App,
) {
    let existing = active_win.borrow().clone();
    if let Some((handle, app)) = existing {
        let activated = handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                if !targets.is_empty() || new_note {
                    let t = targets.clone();
                    app.update(cx, |a, cx| a.open_external_targets(t, new_note, window, cx));
                }
            })
            .is_ok();
        if activated {
            return;
        }
        *active_win.borrow_mut() = None;
    }
    open_sumi_window(targets, new_note, active_win, guard_slot, cx);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--linkify-vault") {
        let dry_run = args.iter().any(|a| a == "--dry-run");
        let explicit_dir = args
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(PathBuf::from);
        let root = explicit_dir.unwrap_or_else(|| {
            let cfg = config::AppConfig::load();
            cfg.last_workspace
                .filter(|p| p.is_dir())
                .unwrap_or_else(config::default_workspace_path)
        });
        let mut total_links = 0usize;
        let mut files_changed = 0usize;
        if let Err(err) = linkify_vault_dir(&root, &root, dry_run, &mut total_links, &mut files_changed) {
            eprintln!("Linkify vault failed: {err}");
            std::process::exit(1);
        }
        let mode = if dry_run { "Would link" } else { "Linked" };
        println!("{mode} {total_links} URL(s) across {files_changed} file(s)");
        return;
    }

    let is_quit = args.iter().any(|a| a == "--quit");
    let is_new_note = args.iter().any(|a| a == "--new-note");

    if is_quit {
        let _ = instance::send_to_existing_instance(&instance::InstanceRequest::quit());
        return;
    }

    let initial_targets: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .collect();

    let req = if is_new_note {
        instance::InstanceRequest::new_note(initial_targets.clone())
    } else {
        instance::InstanceRequest::show(initial_targets.clone())
    };
    if instance::send_to_existing_instance(&req) {
        return;
    }

    gpui_kit::application()
        .with_assets(AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::register_custom_languages();
            theme::apply_kanagawa_dragon_theme(cx);
            ui::register_keybindings(cx);

            let (ipc_tx, ipc_rx) = async_channel::unbounded();
            let guard_slot: GuardSlot = Rc::new(RefCell::new(instance::InstanceGuard::start(ipc_tx)));
            let active_win: ActiveWindow = Rc::new(RefCell::new(None));

            open_sumi_window(
                initial_targets.clone(),
                is_new_note,
                &active_win,
                &guard_slot,
                cx,
            );

            let aw_ipc = active_win.clone();
            let guard_ipc = guard_slot.clone();
            cx.spawn(async move |cx| {
                while let Ok(req) = ipc_rx.recv().await {
                    let _ = cx.update(|cx| match req.action.as_str() {
                        "quit" => {
                            if let Some((handle, app)) = aw_ipc.borrow_mut().take() {
                                let _ = handle.update(cx, |_, window, cx| {
                                    app.update(cx, |a, cx| a.prepare_for_close(window, cx));
                                });
                            }
                            let _ = guard_ipc.borrow_mut().take();
                            cx.quit();
                        }
                        "new_note" => {
                            show_or_open_window(req.targets, true, &aw_ipc, &guard_ipc, cx);
                        }
                        _ => {
                            show_or_open_window(req.targets, false, &aw_ipc, &guard_ipc, cx);
                        }
                    });
                }
            })
            .detach();
        });
}
