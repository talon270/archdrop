/* ─────────────────────────────────────────────────────────────────────────────
   ANDROP · send files, links and text to an Android phone through Quick Share
   · androp               an empty window: choose, drop or paste
   · androp send FILE…    what "Send to phone" in Thunar runs
   · androp clip          what the clipboard key runs
   Each opens the same window with a QR code. The phone that scans it gets the files.
   · Screen, Stage    everything the window shows. ui/app.js only draws it
   · begin            the one place that starts a send
   ───────────────────────────────────────────────────────────────────────────── */
mod items;
mod phone;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard};

use items::{Item, Offer};
use phone::{Code, Failure, Update};
use serde::Serialize;
use tauri::async_runtime::{spawn, JoinHandle};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, RunEvent, WindowEvent};

const USAGE: &str = "androp               choose, drop or paste in the window
androp send FILE…    send these files
androp clip          send what you copied last: files, a picture, a link or text";

#[derive(Clone, Default, Serialize)]
#[serde(tag = "at", rename_all = "lowercase")]
enum Stage {
    #[default]
    Empty,
    /// The code is on the screen.
    Code { svg: String, seconds: u64 },
    /// A phone has scanned it.
    Sending { phone: String, pin: String, sent: u64, total: u64 },
    Done { phone: String },
    /// `sent` counts the bytes that left this PC. The phone did not confirm them.
    Stopped { why: String, sent: u64, bluetooth: bool, expired: bool, unconfirmed: bool },
}

#[derive(Clone, Default, Serialize)]
struct Screen {
    items: Vec<Item>,
    skipped: Vec<String>,
    /// Why the last choice of files or the last paste gave nothing.
    problem: Option<String>,
    #[serde(flatten)]
    stage: Stage,
}

#[derive(Default)]
struct App {
    screen: Screen,
    offer: Option<Offer>,
    task: Option<JoinHandle<()>>,
    /// Counts the codes. A cancelled send can still speak once, and must not be heard.
    round: u64,
}

fn lock(app: &AppHandle) -> MutexGuard<'_, App> {
    app.state::<Mutex<App>>().inner().lock().unwrap_or_else(|e| e.into_inner())
}

fn show(app: &AppHandle, state: &App) {
    let _ = app.emit("screen", &state.screen);
}

/// Show a new code for these items, or for the same ones again.
/// Refuses while a phone is receiving, so that a stray drop cannot break a send.
fn begin(app: &AppHandle, new: Option<Result<Offer, String>>) {
    let mut state = lock(app);
    if matches!(state.screen.stage, Stage::Sending { .. }) {
        return;
    }
    state.screen.problem = None;
    match new {
        Some(Err(why)) => {
            state.screen.problem = Some(why);
            return show(app, &state);
        }
        Some(Ok(offer)) => {
            state.screen.items = offer.items.clone();
            state.screen.skipped = offer.skipped.clone();
            state.offer = Some(offer);
        }
        None => {}
    }
    let Some(payload) = state.offer.as_ref().map(|o| o.payload.clone()) else { return };
    if let Some(old) = state.task.take() {
        old.abort();
    }
    state.round += 1;
    let round = state.round;
    let code = Code::new();
    state.screen.stage = Stage::Code { svg: svg(&code.link), seconds: phone::VALID_FOR.as_secs() };
    let handle = app.clone();
    state.task = Some(spawn(async move {
        let (updates, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let watch = handle.clone();
        let follow = async move {
            while let Some(update) = inbox.recv().await {
                step(&watch, round, update);
            }
        };
        let work = async move { phone::send(payload, &code, &updates).await };
        let (result, ()) = tokio::join!(work, follow);
        end(&handle, round, result);
    }));
    show(app, &state);
}

fn step(app: &AppHandle, round: u64, update: Update) {
    let mut state = lock(app);
    if state.round != round {
        return;
    }
    state.screen.stage = match update {
        Update::Offered { phone, pin } => {
            let total = state.screen.items.iter().map(|i| i.size).sum();
            Stage::Sending { phone, pin, sent: 0, total }
        }
        Update::Progress { phone, sent, total } => Stage::Sending { phone, pin: String::new(), sent, total },
    };
    show(app, &state);
}

fn end(app: &AppHandle, round: u64, result: Result<String, Failure>) {
    let mut state = lock(app);
    if state.round != round {
        return;
    }
    let sent = match state.screen.stage {
        Stage::Sending { sent, .. } => sent,
        _ => 0,
    };
    state.screen.stage = match result {
        Ok(phone) => Stage::Done { phone },
        Err(why) => Stage::Stopped {
            why: why.to_string(),
            sent,
            bluetooth: why == Failure::BluetoothOff,
            expired: why == Failure::NotScanned,
            unconfirmed: matches!(why, Failure::Unconfirmed(_)),
        },
    };
    show(app, &state);
}

/// Black on white in both themes, because phone cameras expect that.
fn svg(link: &str) -> String {
    let code = qrcode::QrCode::new(link).expect("a link of 85 characters fits");
    code.render::<qrcode::render::svg::Color>().min_dimensions(300, 300).build()
}

/* ── what the window can ask for ──────────────────────────────────────────── */

#[tauri::command]
fn screen(app: AppHandle) -> Screen {
    lock(&app).screen.clone()
}

#[tauri::command]
fn pick(app: AppHandle) {
    let on_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        use gtk::prelude::*;
        let window = on_main.get_webview_window("main").and_then(|w| w.gtk_window().ok());
        let action = gtk::FileChooserAction::Open;
        let chooser = gtk::FileChooserNative::new(Some("Open File"), window.as_ref(), action, Some("Send"), None);
        chooser.set_select_multiple(true);
        // GTK does not keep this kind of dialog alive, so its own callback does until it closes.
        let keep = std::cell::RefCell::new(Some(chooser.clone()));
        chooser.connect_response(move |chooser, answer| {
            if answer == gtk::ResponseType::Accept {
                begin(&on_main, Some(items::from_paths(chooser.filenames())));
            }
            chooser.destroy();
            keep.borrow_mut().take();
        });
        chooser.show();
    });
}

#[tauri::command]
async fn paste(app: AppHandle) {
    begin(&app, Some(items::from_clipboard().await));
}

/// A new code for the same items. `bluetooth` is true only from the button that says so.
#[tauri::command]
async fn again(app: AppHandle, bluetooth: bool) {
    if bluetooth {
        if let Err(why) = phone::bluetooth_on().await {
            return begin(&app, Some(Err(why.to_string())));
        }
    }
    begin(&app, None);
}

/// Stop a send, or go back to the empty window. The dropped connection tells the phone.
#[tauri::command]
fn clear(app: AppHandle) {
    let mut state = lock(&app);
    if let Some(task) = state.task.take() {
        task.abort();
    }
    state.round += 1;
    state.offer = None;
    state.screen = Screen::default();
    show(&app, &state);
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let paths = |rest: &[std::ffi::OsString]| rest.iter().map(PathBuf::from).collect::<Vec<_>>();
    let (files, clip) = match args.split_first() {
        None => (None, false),
        Some((command, rest)) if command == "send" => (Some(paths(rest)), false),
        Some((command, [])) if command == "clip" => (None, true),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    tauri::Builder::default()
        .manage(Mutex::new(App::default()))
        .invoke_handler(tauri::generate_handler![screen, pick, paste, again, clear, quit])
        .on_window_event(|window, event| {
            let WindowEvent::DragDrop(drag) = event else { return };
            let _ = window.emit("drag", matches!(drag, DragDropEvent::Enter { .. } | DragDropEvent::Over { .. }));
            if let DragDropEvent::Drop { paths, .. } = drag {
                begin(window.app_handle(), Some(items::from_paths(paths.clone())));
            }
        })
        .setup(move |app| {
            let app = app.handle().clone();
            if clip {
                spawn(paste(app));
            } else if let Some(files) = files {
                begin(&app, Some(items::from_paths(files)));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the window can be built")
        .run(|app, event| {
            // The offer owns a copied picture on the disk, and removes it when it goes.
            if let RunEvent::Exit = event {
                lock(app).offer = None;
            }
        });
    ExitCode::SUCCESS
}
