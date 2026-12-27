/* ─────────────────────────────────────────────────────────────────────────────
   ANDROP · send files, links and text to an Android phone through Quick Share, and get them from it
   · androp               an empty window: choose, drop or paste, or share from the phone to this PC
   · androp send FILE…    what "Send to phone" in Thunar runs
   · androp clip          what the clipboard key runs
   To send, the window shows a QR code. The phone that scans it gets the files.
   · Screen, Stage    everything the window shows. ui/app.js only draws it
   · begin            the one place that starts a send
   · wait             the empty window, and the one place that makes this PC visible to phones
   ───────────────────────────────────────────────────────────────────────────── */
mod items;
mod phone;
mod receive;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use items::{Item, Offer};
use phone::{Code, Failure, Update};
use receive::{Arrival, Content};
use serde::Serialize;
use tauri::async_runtime::{block_on, spawn, JoinHandle};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, RunEvent, WindowEvent};
use tokio::sync::mpsc;

const USAGE: &str = "androp               choose, drop or paste in the window, or share from the phone to this PC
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
    /// A phone wants to send, and waits for the click.
    Asking { phone: String, pin: String },
    Receiving { phone: String, sent: u64, total: u64 },
    /// `text` is true for a link too: it can be copied.
    /// `more` is true if the text holds more than the link that the window shows.
    Arrived { phone: String, link: Option<String>, text: bool, more: bool },
    /// `sent` counts the bytes that left this PC. The phone did not confirm them.
    Stopped { why: String, sent: u64, bluetooth: bool, expired: bool, unconfirmed: bool, received: Option<Vec<usize>> },
}

#[derive(Clone, Default, Serialize)]
struct Screen {
    items: Vec<Item>,
    skipped: Vec<String>,
    /// The name that phones show for this PC, while they can see it.
    visible_as: Option<String>,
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
    /// Carries the click on Accept or Decline.
    click: Option<mpsc::Sender<bool>>,
    /// What the phone sent as text. The window never gets it, except a link.
    text: Option<String>,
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
/// Refuses while a phone sends or receives, so that a stray drop cannot break a transfer.
fn begin(app: &AppHandle, new: Option<Result<Offer, String>>) {
    let mut state = lock(app);
    if matches!(state.screen.stage, Stage::Sending { .. }) {
        return;
    }
    // A phone can ask while the file dialog is open, so say that the choice is lost.
    if matches!(state.screen.stage, Stage::Asking { .. } | Stage::Receiving { .. }) {
        state.screen.problem = Some("Not sent, because a phone is sending to this PC. Choose it again after that.".into());
        return show(app, &state);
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
    (state.click, state.text, state.screen.visible_as) = (None, None, None);
    let round = state.round;
    let code = Code::new();
    state.screen.stage = Stage::Code { svg: svg(&code.link), seconds: phone::VALID_FOR.as_secs() };
    let handle = app.clone();
    state.task = Some(spawn(async move {
        let (updates, mut inbox) = mpsc::unbounded_channel();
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
            received: None,
        },
    };
    show(app, &state);
}

/* ── receiving ────────────────────────────────────────────────────────────── */

/// The empty window. Phones can see this PC while it waits here, and only then.
fn wait(app: &AppHandle, problem: Option<String>) {
    let mut state = lock(app);
    let old = state.task.take();
    if let Some(old) = &old {
        old.abort();
    }
    state.round += 1;
    let round = state.round;
    let (click, mut answer) = mpsc::channel(1);
    (state.offer, state.text, state.click) = (None, None, Some(click));
    state.screen = Screen { problem, visible_as: Some(receive::pc_name()), ..Screen::default() };
    let handle = app.clone();
    state.task = Some(spawn(async move {
        // The old one holds the port until it is really over.
        if let Some(old) = old {
            let _ = old.await;
        }
        let (updates, mut inbox) = mpsc::unbounded_channel();
        let watch = handle.clone();
        let follow = async move {
            while let Some(update) = inbox.recv().await {
                receive_step(&watch, round, update);
            }
        };
        let folder = downloads(&handle);
        let work = async move { receive::receive(&folder, &updates, &mut answer).await };
        let (result, ()) = tokio::join!(work, follow);
        received(&handle, round, result);
    }));
    show(app, &state);
}

fn downloads(app: &AppHandle) -> PathBuf {
    let folder = app.path().download_dir().or_else(|_| app.path().home_dir()).unwrap_or_else(|_| "/tmp".into());
    // If this fails, the write fails too, and that one has a place to say so.
    let _ = std::fs::create_dir_all(&folder);
    folder
}

fn receive_step(app: &AppHandle, round: u64, update: receive::Update) {
    let mut state = lock(app);
    if state.round != round {
        return;
    }
    state.screen.stage = match update {
        receive::Update::Asking { phone, pin, items } => {
            (state.screen.items, state.screen.problem) = (items, None);
            Stage::Asking { phone, pin }
        }
        receive::Update::Progress { phone, sent, total } => Stage::Receiving { phone, sent, total },
    };
    show(app, &state);
}

fn received(app: &AppHandle, round: u64, result: Result<Option<Arrival>, receive::Stopped>) {
    use receive::Failure::*;
    let mut state = lock(app);
    if state.round != round {
        return;
    }
    state.screen.stage = match result {
        Ok(Some(Arrival { phone, content: Content::Files })) => Stage::Arrived { phone, link: None, text: false, more: false },
        Ok(Some(Arrival { phone, content: Content::Text(text) })) => {
            let link = items::link_in(&text);
            if link.is_none() {
                let name = format!("Text, {} characters", text.chars().count());
                state.screen.items = vec![Item { name, size: text.len() as u64 }];
            }
            let more = link.is_some() && text.split_whitespace().nth(1).is_some();
            state.text = Some(text);
            Stage::Arrived { phone, link, text: true, more }
        }
        // Nothing was lost, so go on waiting.
        Ok(None) => {
            drop(state);
            return wait(app, None);
        }
        Err(stopped) if matches!(stopped.why, Unanswered(_) | NoSpace(_) | TooMany(_) | Unsupported(_)) => {
            drop(state);
            return wait(app, Some(stopped.why.to_string()));
        }
        Err(stopped) if matches!(stopped.why, PortTaken | Network(_)) => {
            (state.screen.visible_as, state.screen.problem) = (None, Some(stopped.why.to_string()));
            return show(app, &state);
        }
        Err(stopped) => Stage::Stopped {
            why: stopped.why.to_string(),
            sent: 0,
            bluetooth: false,
            expired: false,
            unconfirmed: false,
            received: Some(stopped.saved),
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

/// Stop a transfer, or go back to the empty window. The dropped connection tells the phone.
#[tauri::command]
fn clear(app: AppHandle) {
    let receiving = matches!(lock(&app).screen.stage, Stage::Receiving { .. });
    wait(&app, receiving.then(|| "Cancelled. Files that were already complete are in Downloads.".into()));
}

#[tauri::command]
fn answer(app: AppHandle, yes: bool) {
    let state = lock(&app);
    if let (Stage::Asking { .. }, Some(click)) = (&state.screen.stage, &state.click) {
        let _ = click.try_send(yes);
    }
}

/// Open the link that arrived, or the folder with the files.
#[tauri::command]
async fn open(app: AppHandle) {
    let target = match &lock(&app).screen.stage {
        Stage::Arrived { link: Some(link), .. } => link.into(),
        _ => downloads(&app).into_os_string(),
    };
    if let Err(e) = tokio::process::Command::new("xdg-open").arg(target).spawn() {
        problem(&app, format!("It could not be opened: {e}"));
    }
}

#[tauri::command]
async fn copy(app: AppHandle) {
    let text = lock(&app).text.clone();
    if let Err(why) = items::to_clipboard(&text.unwrap_or_default()).await {
        problem(&app, why);
    }
}

fn problem(app: &AppHandle, why: String) {
    let mut state = lock(app);
    state.screen.problem = Some(why);
    show(app, &state);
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
        .invoke_handler(tauri::generate_handler![screen, pick, paste, again, clear, answer, open, copy, quit])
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
            } else {
                wait(&app, None);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the window can be built")
        .run(|app, event| {
            // The offer owns a copied picture on the disk, and removes it when it goes.
            // A transfer has to end here, or a half file stays in Downloads.
            if let RunEvent::Exit = event {
                let mut state = lock(app);
                state.offer = None;
                let task = state.task.take();
                drop(state);
                if let Some(task) = task {
                    task.abort();
                    let _ = block_on(async { tokio::time::timeout(Duration::from_secs(2), task).await });
                }
            }
        });
    ExitCode::SUCCESS
}
