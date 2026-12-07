//! Backup and restore workflows for the desktop app.
//!
//! Users can start a backup or restore from:
//!
//! - Settings › General
//! - The sign-in page when no account exists
//! - The main window when the local mail database fails to open
//!
//! `catmail_core::backup` handles the archive format and staging, while
//! `catmail_frontend::settings::backup` provides the dialog copy.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use catmail_core::backup::{
    BackupOptions, Job, Key, Progress, StagedRestore, inspect, is_encrypted, unlock,
};
use catmail_core::{BackupManifest, BackupScope, Error, SecretString};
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

/// Tracks whether a backup or restore operation is active in this window.
#[derive(Default)]
struct Working(bool);

/// Returns `true` when this window has no active backup or restore operation.
pub fn idle(w: Window) -> bool {
    !w.local::<Working>().with(|working| working.0)
}

/// Marks a backup or restore operation as active, or returns `false` if one is already running.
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

/// Chosen backup scope and optional passphrase for encrypting account passwords.
type Chosen = (BackupScope, Option<SecretString>);

/// One-shot sender for the backup options dialog result (`None` if cancelled).
type Answer = Rc<Cell<Option<oneshot::Sender<Option<Chosen>>>>>;

/// Holds the response channel while the backup options dialog is open.
#[derive(Clone, Default)]
struct Asking(Option<Answer>);

/// Active long-running backup or restore job tracked by this window's progress dialog.
#[derive(Clone, Default)]
struct Following(Option<(i18n::Text, Job)>);

/// Shows the progress dialog for `job` when `scope` requires a long operation, until [`unfollow`].
fn follow(w: Window, scope: BackupScope, title: i18n::Text, job: &Job) {
    if backup::takes_a_while(scope) {
        w.local::<Following>()
            .set(Following(Some((title, job.clone()))));
    }
}

fn unfollow(w: Window) {
    w.local::<Following>().set(Following(None));
}

/// Modal progress dialog for long-running backup and restore jobs, with a Cancel button.
pub fn progress_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<Following>().get().0 {
        Some((title, job)) => progress_form(w, title, job).into_element(),
        None => view().into_element(),
    })
}

fn progress_form(w: Window, title: i18n::Text, job: Job) -> impl IntoElement {
    let shown = signal(job.progress());
    // Disable the Cancel button once requested until the job finishes and closes the dialog.
    let stopping = signal(false);
    let following = job.clone();
    spawn(async move {
        let mut seen = shown.get_untracked();
        loop {
            seen = following.progress_after(seen).await;
            shown.set(seen);
        }
    });
    let stop = Rc::new(move || {
        stopping.set(true);
        job.cancel();
    });
    let on_escape = stop.clone();
    // Show an indeterminate bar while the database is being copied.
    let bar = form::progress(i18n::text_now(&title), move || {
        shown.get().map(Progress::fraction)
    });
    let cancel = form::form_button(
        i18n::key("common.cancel"),
        false,
        move || stopping.get(),
        move || stop(),
    );
    form::modal(
        w,
        360.0,
        move || on_escape(),
        view()
            .gap(px(16.0))
            .child(form::title(title))
            .child(bar)
            .child(form::buttons(Some(cancel.into_element()), None)),
    )
}

/// Prompts for backup scope, optional passphrase, and destination path, then writes the backup.
///
/// Calls `chosen` after the user picks a destination file so the caller (such as Settings) can
/// close before the progress dialog appears.
pub fn back_up(w: Window, chosen: impl Fn() + 'static) {
    if !begin(w) {
        return;
    }
    let options = options(w);
    w.spawn(async move {
        let written = match options.await {
            Some((scope, passphrase)) => save(w, scope, passphrase, chosen).await,
            // The user cancelled the options dialog; nothing was written.
            None => Ok(None),
        };
        w.local::<Working>().set(Working(false));
        match written {
            Ok(Some(path)) => notify(w, Level::Info, backup::backed_up(&path)),
            Ok(None) => {}
            Err(e) => report(w, i18n::key("error.back_up"), e),
        }
    });
}

/// Opens [`options_dialog`] and resolves to the user's choices, or `None` if cancelled.
fn options(w: Window) -> impl Future<Output = Option<Chosen>> {
    let (tell, told) = oneshot::channel();
    let asking = Asking(Some(Rc::new(Cell::new(Some(tell)))));
    w.local::<Asking>().set(asking);
    async move { told.await.ok().flatten() }
}

/// Modal dialog rendered while [`back_up`] prompts for backup options.
pub fn options_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<Asking>().get().0 {
        Some(tell) => options_form(w, tell).into_element(),
        None => view().into_element(),
    })
}

fn options_form(w: Window, tell: Answer) -> impl IntoElement {
    let with_mail = signal(false);
    let with_passwords = signal(false);
    let (first, again) = (signal(String::new()), signal(String::new()));
    let wrong = signal(None::<i18n::Text>);
    // Close the dialog and deliver the user's selection (or `None` on cancel).
    let answer = Rc::new(move |chosen: Option<Chosen>| {
        w.local::<Asking>().set(Asking(None));
        if let Some(tell) = tell.take() {
            let _ = tell.send(chosen);
        }
    });
    let cancel = {
        let answer = answer.clone();
        move || answer(None)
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
        // Read the scope before closing the dialog disposes its signals.
        let scope = backup::scope(with_mail.get_untracked());
        answer(Some((scope, passphrase)));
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
    let mail = form::toggle(
        i18n::key("backup.include_mail"),
        move || with_mail.get(),
        move |with| with_mail.set(with),
    );
    let include = form::toggle(
        i18n::key("backup.include_passwords"),
        move || with_passwords.get(),
        move |with| {
            with_passwords.set(with);
            // Clear passphrase inputs whenever the toggle hides or reveals them.
            first.set(String::new());
            again.set(String::new());
            wrong.set(None);
        },
    );
    // Show passphrase fields only when the user chooses to include passwords.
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
        cancel.clone(),
        view()
            .gap(px(12.0))
            .child(form::title(backup::options_title()))
            .child(mail)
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

/// Prompts for a save location and writes the backup file.
///
/// Returns the written path, or `None` if the user cancelled the file dialog or the job.
async fn save(
    w: Window,
    scope: BackupScope,
    passphrase: Option<SecretString>,
    chosen: impl FnOnce(),
) -> Result<Option<PathBuf>, String> {
    let dialog = SaveDialog::new().file_name(backup::file_name());
    // Omit the filter on Linux because GTK appends the extension twice when the default
    // file name already ends with `.catmailbackup`.
    #[cfg(not(target_os = "linux"))]
    let dialog = dialog.filter(filter());
    let Some(path) = pick_save_path(dialog).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    chosen();
    let options = BackupOptions {
        config_dir: shell::config_dir(),
        // The OS save dialog already confirmed overwriting an existing file.
        replace: true,
        passphrase,
        scope,
    };
    let job = Job::new();
    follow(w, scope, backup::backing_up_title(), &job);
    let made = client().back_up(path.clone(), options, job).await;
    unfollow(w);
    match made {
        Ok(_) => Ok(Some(path)),
        Err(Error::Cancelled) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Prompts for a backup file, confirms the restore, stages the data, and restarts the app.
///
/// Calls `chosen` after the user picks a file so the caller can close before confirmation.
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

/// Inspects `file`, confirms replacement with the user, stages the restore, and restarts the app.
///
/// Runs the staging and restart in the app root rather than the window task: once staged, the
/// backup replaces local data on the next launch, so the restart must proceed even if the user
/// closes this window mid-operation.
async fn restore_file(w: Window, file: PathBuf) -> Result<(), String> {
    let encrypted = {
        let file = file.clone();
        let read = off_thread(move || is_encrypted(&file)).await;
        read.ok_or_else(quitting)?.map_err(|e| e.to_string())?
    };
    let (key, manifest) = if encrypted {
        // The user cancelled the passphrase prompt; abort without error.
        let Some((key, manifest)) = key_of(w, file.clone()).await else {
            return Ok(());
        };
        (Some(key), manifest)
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
        // No engine is open, so treat the existing unreadable data as about to be replaced.
        None => true,
    };
    if !form::confirmed(backup::restore(&manifest, replaces)).await {
        return Ok(());
    }
    // Show progress if the backup includes mail; cancelling aborts cleanly with no changes.
    let job = Job::new();
    follow(w, manifest.scope, backup::restoring_title(), &job);
    let (tell, told) = oneshot::channel();
    let (reached, staged) = oneshot::channel();
    shell::in_root(async move {
        let outcome = stage(file, key, job).await;
        // Signal the window to dismiss its progress dialog whether staging succeeded or failed.
        let _ = reached.send(());
        let settings = match outcome {
            Ok(Some(staged)) => write_settings(staged).await,
            Ok(None) => {
                let _ = tell.send(Ok(()));
                return;
            }
            Err(e) => {
                if tell.send(Err(e.clone())).is_err() {
                    tracing::error!(error = e, "couldn't restore the backup");
                }
                return;
            }
        };
        if let Err(e) = settings {
            tracing::error!(error = e, "couldn't write the backup's settings back");
            // Notify the originating window if it is still open, then restart anyway since
            // the mail database is already staged.
            if !tell.is_canceled() {
                form::told(backup::settings_not_restored(&e)).await;
            }
        }
        shell::restart_restored();
        let _ = tell.send(Ok(()));
    });
    let _ = staged.await;
    unfollow(w);
    told.await.unwrap_or(Ok(()))
}

fn quitting() -> String {
    "the app is quitting".to_owned()
}

/// Prompts for the passphrase to `file` until it unlocks or the user cancels.
///
/// Derives the decryption [`Key`] once here so later restore steps do not re-derive it.
fn key_of(w: Window, file: PathBuf) -> impl Future<Output = Option<(Key, BackupManifest)>> {
    let request = form::NameRequest {
        title: backup::passphrase_title(),
        name: String::new(),
        placeholder_key: None,
        ok_key: "common.continue",
        failure_key: "error.restore_passphrase",
        may_be_empty: false,
        masked: true,
        request: Rc::new(move |typed| {
            let file = file.clone();
            Box::pin(async move {
                let passphrase = SecretString::from(typed);
                let opened = off_thread(move || {
                    let key = unlock(&file, &passphrase)?;
                    let manifest = inspect(&file, Some(&key))?;
                    Ok((key, manifest))
                });
                opened.await.unwrap_or(Err(Error::Closed))
            })
        }),
    };
    form::asked_name(w, request)
}

/// Stages `file` for restore on next launch, returning `None` if the user cancelled.
async fn stage(file: PathBuf, key: Option<Key>, job: Job) -> Result<Option<StagedRestore>, String> {
    let staged = match engine::open() {
        Some(client) => client.stage_restore(file, key, job).await,
        None => {
            let builder = engine::restorer().ok_or_else(quitting)?;
            let staged = off_thread(move || builder.stage_restore(&file, key.as_ref(), &job)).await;
            staged.ok_or_else(quitting)?
        }
    };
    match staged {
        Ok(staged) => Ok(Some(staged)),
        Err(Error::Cancelled) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Writes the settings from `staged` into the config directory for the next launch.
async fn write_settings(staged: StagedRestore) -> Result<(), String> {
    let Some(dir) = shell::config_dir().filter(|_| staged.has_config()) else {
        return Ok(());
    };
    let written = off_thread(move || {
        // Prevent this process from overwriting the restored settings file on exit.
        shell::stop_saving_settings();
        staged.write_config(&dir)
    })
    .await;
    let written = written.ok_or_else(quitting)?;
    written.map_err(|e| e.to_string())
}

/// Displays a one-time notice after the app restarts from a restored backup.
pub fn tell_restored(w: Window, client: &catmail_core::MailClient) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if client.restored() && !TOLD.swap(true, Ordering::SeqCst) {
        notify(w, Level::Info, backup::restored());
    }
}
