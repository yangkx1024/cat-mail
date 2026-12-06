//! Backing up and restoring from the app: Settings › General, the sign-in page while
//! there is no account, and the main window when the mail data couldn't be opened. The
//! file is the engine's (`catmail_core::backup`), what the dialogs say
//! `catmail_frontend::settings::backup`'s.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use catmail_core::backup::{BackupOptions, StagedRestore, inspect, is_encrypted};
use catmail_core::{BackupManifest, SecretString};
use catmail_frontend::settings::backup;
use futures_channel::oneshot;
use nsh_core::element::{pick_paths, pick_save_path};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;

use crate::engine::{self, client};
use crate::form;
use crate::shell::i18n;
use crate::shell::tasks::off_thread;
use crate::shell::{self, Window};
use crate::toast::{Level, notify, report};

/// A backup or a restore is under way in this window: one at a time.
#[derive(Default)]
struct Working(bool);

/// Whether the window can start a backup or a restore: its buttons follow it.
pub fn idle(w: Window) -> bool {
    !w.local::<Working>().with(|working| working.0)
}

/// Starts one, unless one is under way.
fn begin(w: Window) -> bool {
    let working = w.local::<Working>();
    if working.with_untracked(|working| working.0) {
        return false;
    }
    working.set(Working(true));
    true
}

fn filter() -> FileFilter {
    FileFilter::new(i18n::text_now(&backup::file_type()), [backup::EXTENSION])
}

/// The dialog a backup starts with, while it is open: what runs once the backup's file
/// is picked.
#[derive(Clone, Default)]
struct Asking(Option<Rc<dyn Fn()>>);

/// Asks whether the backup takes the passwords along (under a passphrase, typed twice),
/// then where to save it, and writes it there: what no server has, and the settings.
/// `chosen` runs once a file is picked, before it is written: for what asked to get out
/// of the way of what the window says next (the settings dialog covers it).
pub fn back_up(w: Window, chosen: impl Fn() + 'static) {
    if begin(w) {
        w.local::<Asking>().set(Asking(Some(Rc::new(chosen))));
    }
}

/// The dialog [`back_up`] asks with.
pub fn options_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<Asking>().get().0 {
        Some(chosen) => options_form(w, chosen).into_element(),
        None => view().into_element(),
    })
}

fn options_form(w: Window, chosen: Rc<dyn Fn()>) -> impl IntoElement {
    let with_passwords = signal(false);
    let (first, again) = (signal(String::new()), signal(String::new()));
    let wrong = signal(None::<i18n::Text>);
    let close = move || w.local::<Asking>().set(Asking(None));
    let cancel = move || {
        close();
        w.local::<Working>().set(Working(false));
    };
    let submit = Rc::new(move || {
        let passphrase = if with_passwords.get_untracked() {
            let typed = first.with_untracked(|first| {
                again.with_untracked(|again| backup::new_passphrase(first, again))
            });
            match typed {
                Ok(passphrase) => Some(passphrase),
                Err(why) => return wrong.set(Some(why)),
            }
        } else {
            None
        };
        close();
        let chosen = chosen.clone();
        save(w, passphrase, move || chosen());
    });
    let on_enter = submit.clone();
    let field = move |label: &'static str, help: Option<&'static str>, value: Signal<String>| {
        let submit = on_enter.clone();
        let input = form::text_input()
            .masked(true)
            .on_change(move |typed: &str| value.set(typed.to_owned()))
            .on_submit(move |_: &str| submit());
        form::field(i18n::key(label), help.map(i18n::Text::key), input)
    };
    let include = form::toggle(
        i18n::key("backup.include_passwords"),
        move || with_passwords.get(),
        move |with| {
            with_passwords.set(with);
            // The fields come back empty: what was typed in them goes with them.
            first.set(String::new());
            again.set(String::new());
            wrong.set(None);
        },
    );
    // The passphrase only once the passwords are to go along.
    let fields = dynamic(move || {
        if !with_passwords.get() {
            return view().into_element();
        }
        view()
            .gap(px(12.0))
            .child(field("backup.passphrase", None, first))
            .child(field(
                "backup.passphrase_again",
                Some("backup.passphrase_help"),
                again,
            ))
            .into_element()
    });
    form::modal(
        w,
        400.0,
        cancel,
        view()
            .gap(px(12.0))
            .child(form::title(backup::options_title()))
            .child(include)
            .child(fields)
            .child(form::error_text(move || {
                wrong.with(|wrong| wrong.as_ref().map(i18n::text))
            }))
            .child(form::actions(
                Some(Rc::new(cancel)),
                i18n::key("common.continue"),
                || false,
                move || submit(),
            )),
    )
}

/// Asks where to save the backup and writes it, with the passwords if it has a
/// passphrase to encrypt them with.
fn save(w: Window, passphrase: Option<SecretString>, chosen: impl FnOnce() + 'static) {
    let dialog = SaveDialog::new()
        .file_name(backup::file_name())
        .filter(filter());
    let path = pick_save_path(dialog);
    w.spawn(async move {
        let written = async {
            let Some(path) = path.await.map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            chosen();
            let options = BackupOptions {
                config_dir: shell::config_dir(),
                // The dialog asked before giving a file that is there.
                replace: true,
                passphrase,
            };
            let made = client().back_up(path.clone(), options).await;
            made.map_err(|e| e.to_string())?;
            Ok::<_, String>(Some(path))
        }
        .await;
        w.local::<Working>().set(Working(false));
        match written {
            Ok(Some(path)) => notify(w, Level::Info, backup::backed_up(&path)),
            Ok(None) => {}
            Err(e) => report(w, i18n::key("error.back_up"), e),
        }
    });
}

/// Asks for a backup file and, once the user has seen what is in it and what it
/// replaces, puts it in place: it is staged, the settings are written back, and the app
/// starts again to open it. With the engine open, or over mail data it couldn't open.
/// `chosen` as for [`back_up`]: the question comes next.
pub fn restore(w: Window, chosen: impl FnOnce() + 'static) {
    if !begin(w) {
        return;
    }
    let dialog = OpenDialog::files()
        .filter(filter())
        .button_label(i18n::t_now("backup.choose"));
    let picked = pick_paths(dialog);
    w.spawn(async move {
        let file = match picked.await {
            Ok(paths) => paths.and_then(|paths| paths.into_iter().next()),
            Err(e) => {
                report(w, i18n::key("error.choose_file"), e);
                None
            }
        };
        let failed = match file {
            Some(file) => {
                chosen();
                restore_file(w, file).await.err()
            }
            None => None,
        };
        w.local::<Working>().set(Working(false));
        if let Some(e) = failed {
            report(w, i18n::key("error.restore"), e);
        }
    });
}

/// Restores the backup `file` if the user agrees to what it replaces, and starts the app
/// again; else why it couldn't be, nothing changed.
///
/// Asking is the window's. What follows the answer is the app's: once the backup is
/// staged it takes the place of what the app has whenever the app next starts, so the
/// restart must come whether the window that asked is still open or not. Left to the
/// window, closing it meanwhile would leave the app running on mail data about to be
/// replaced, with whatever is done in it.
async fn restore_file(w: Window, file: PathBuf) -> Result<(), String> {
    let encrypted = {
        let file = file.clone();
        let read = off_thread(move || is_encrypted(&file)).await;
        read.ok_or_else(quitting)?.map_err(|e| e.to_string())?
    };
    let (passphrase, manifest) = if encrypted {
        // Given up on: nothing was restored, and nothing is wrong.
        let Some((passphrase, manifest)) = passphrase_of(w, file.clone()).await else {
            return Ok(());
        };
        (Some(passphrase), manifest)
    } else {
        let file = file.clone();
        let read = off_thread(move || inspect(&file, None)).await;
        let manifest = read.ok_or_else(quitting)?.map_err(|e| e.to_string())?;
        (None, manifest)
    };
    let replaces = match engine::open() {
        Some(client) => {
            let accounts = client.list_accounts().await;
            !accounts.map_err(|e| e.to_string())?.is_empty()
        }
        // What couldn't be opened is still the user's, and gone after this.
        None => true,
    };
    if !form::confirmed(backup::restore(&manifest, replaces)).await {
        return Ok(());
    }
    let (tell, told) = oneshot::channel();
    shell::in_root(async move {
        let settings = match stage(file, passphrase).await {
            Ok(settings) => settings,
            Err(e) => {
                if tell.send(Err(e.clone())).is_err() {
                    tracing::error!(error = e, "couldn't restore the backup");
                }
                return;
            }
        };
        if let Err(e) = settings {
            tracing::error!(error = e, "couldn't write the backup's settings back");
            // Told in the window that asked, if it is still there: which half is
            // restored, and why the other isn't. The app starts again either way.
            if !tell.is_canceled() {
                form::told(backup::settings_not_restored(&e)).await;
            }
        }
        shell::restart_restored();
        let _ = tell.send(Ok(()));
    });
    told.await.unwrap_or(Ok(()))
}

fn quitting() -> String {
    "the app is quitting".to_owned()
}

/// Asks for the passphrase of the encrypted backup `file` until one opens it, and gives
/// it with what the backup then says is in it; `None` if the user gave up. The dialog
/// stays open while a passphrase is tried (a second or so), and says when it is wrong.
fn passphrase_of(
    w: Window,
    file: PathBuf,
) -> impl Future<Output = Option<(SecretString, BackupManifest)>> {
    let (tell, told) = oneshot::channel();
    // Dropped with the dialog, which is how a closed one answers.
    let tell = Rc::new(RefCell::new(Some(tell)));
    let request = form::NameRequest {
        title: backup::passphrase_title(),
        name: String::new(),
        placeholder_key: None,
        ok_key: "common.continue",
        failure_key: "error.restore_passphrase",
        may_be_empty: false,
        masked: true,
        request: Rc::new(move |typed| {
            let (file, tell) = (file.clone(), tell.clone());
            Box::pin(async move {
                let passphrase = SecretString::from(typed);
                let tried = passphrase.clone();
                let read = off_thread(move || inspect(&file, Some(&tried))).await;
                let manifest = read.unwrap_or(Err(catmail_core::Error::Closed))?;
                if let Some(tell) = tell.borrow_mut().take() {
                    let _ = tell.send((passphrase, manifest));
                }
                Ok(())
            })
        }),
    };
    form::ask_name(w, request);
    async move { told.await.ok() }
}

/// Stages the backup `file` for the app to start again with, and writes its settings
/// back: `Ok` once it is staged, with what came of the settings; else why it couldn't
/// be staged, nothing changed.
async fn stage(
    file: PathBuf,
    passphrase: Option<SecretString>,
) -> Result<Result<(), String>, String> {
    let staged = match engine::open() {
        Some(client) => client.stage_restore(file, passphrase).await,
        None => {
            let builder = engine::restorer().ok_or_else(quitting)?;
            let staged =
                off_thread(move || builder.stage_restore(&file, passphrase.as_ref())).await;
            staged.ok_or_else(quitting)?
        }
    };
    let staged = staged.map_err(|e| e.to_string())?;
    Ok(write_settings(staged).await)
}

/// Puts the settings the backup carried in the config directory, for the app that
/// starts next.
async fn write_settings(staged: StagedRestore) -> Result<(), String> {
    let Some(dir) = shell::config_dir().filter(|_| staged.has_config()) else {
        return Ok(());
    };
    let written = off_thread(move || {
        // The file is the backup's from here on: this run no longer writes its own over
        // it.
        shell::stop_saving_settings();
        staged.write_config(&dir)
    })
    .await;
    let written = written.ok_or_else(quitting)?;
    written.map_err(|e| e.to_string())
}

/// Says, once in the window the app came up with, that a backup took the place of what
/// the app had: the restart was for that.
pub fn tell_restored(w: Window, client: &catmail_core::MailClient) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if client.restored() && !TOLD.swap(true, Ordering::SeqCst) {
        notify(w, Level::Info, backup::restored());
    }
}
