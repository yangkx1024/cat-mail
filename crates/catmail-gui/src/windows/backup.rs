//! Backing up and restoring from the app: Settings › General, the sign-in page while
//! there is no account, and the main window when the mail data couldn't be opened. The
//! file is the engine's (`catmail_core::backup`), what the dialogs say
//! `catmail_frontend::settings::backup`'s.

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

/// What a backup is to have in it: of that scope, and the passwords if there is a
/// passphrase to encrypt them with.
type Chosen = (BackupScope, Option<SecretString>);

/// Where the answer of the dialog a backup starts with goes, once: what was chosen, or
/// `None` for a dialog closed without.
type Answer = Rc<Cell<Option<oneshot::Sender<Option<Chosen>>>>>;

/// The dialog a backup starts with, while it is open.
#[derive(Clone, Default)]
struct Asking(Option<Answer>);

/// The backup being written or read that the window follows, while it is: what its
/// dialog is called, and the way to it. Only one that takes a while.
#[derive(Clone, Default)]
struct Following(Option<(i18n::Text, Job)>);

/// Follows `job` in the window if a backup of that scope takes a while, until
/// [`unfollow`].
fn follow(w: Window, scope: BackupScope, title: i18n::Text, job: &Job) {
    if backup::takes_a_while(scope) {
        w.local::<Following>()
            .set(Following(Some((title, job.clone()))));
    }
}

fn unfollow(w: Window) {
    w.local::<Following>().set(Following(None));
}

/// The dialog a backup with the mail in it is written and read under: how far it is,
/// and Cancel, which leaves nothing of it.
pub fn progress_dialog(w: Window) -> impl IntoElement {
    dynamic(move || match w.local::<Following>().get().0 {
        Some((title, job)) => progress_form(w, title, job).into_element(),
        None => view().into_element(),
    })
}

fn progress_form(w: Window, title: i18n::Text, job: Job) -> impl IntoElement {
    let shown = signal(job.progress());
    // Stopped, until the work says so by ending: the dialog goes with it.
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
    // No measure yet while the database is copied.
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

/// Asks whether the backup takes the mail kept here and the passwords along (those
/// under a passphrase, typed twice), then where to save it, and writes it there: what
/// no server has, and the settings.
/// `chosen` runs once a file is picked, before it is written: for what asked to get out
/// of the way of what the window says next (the settings dialog covers it).
pub fn back_up(w: Window, chosen: impl Fn() + 'static) {
    if !begin(w) {
        return;
    }
    let options = options(w);
    w.spawn(async move {
        let written = match options.await {
            Some((scope, passphrase)) => save(w, scope, passphrase, chosen).await,
            // Given up on at the question: nothing written, and nothing wrong.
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

/// Opens the dialog a backup starts with ([`options_dialog`]): what it is to have in
/// it, or `None` if the dialog was closed without.
fn options(w: Window) -> impl Future<Output = Option<Chosen>> {
    let (tell, told) = oneshot::channel();
    let asking = Asking(Some(Rc::new(Cell::new(Some(tell)))));
    w.local::<Asking>().set(asking);
    async move { told.await.ok().flatten() }
}

/// The dialog [`back_up`] asks with.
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
    // Closes the dialog, with what it was closed on.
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
        // Before the dialog goes, and its signals with it.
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

/// Asks where to save the backup and writes it: of that scope, with the passwords if it
/// has a passphrase to encrypt them with. One with the mail in it under a dialog that
/// says how far it is. Where it was written; `None` if no file was picked or it was
/// stopped, nothing written.
async fn save(
    w: Window,
    scope: BackupScope,
    passphrase: Option<SecretString>,
    chosen: impl FnOnce(),
) -> Result<Option<PathBuf>, String> {
    let dialog = SaveDialog::new().file_name(backup::file_name());
    // GTK's dialog adds the file type's ending to a name that has it already
    // (`.catmailbackup.catmailbackup`): the name says the type there.
    #[cfg(not(target_os = "linux"))]
    let dialog = dialog.filter(filter());
    let Some(path) = pick_save_path(dialog).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    chosen();
    let options = BackupOptions {
        config_dir: shell::config_dir(),
        // The dialog asked before giving a file that is there.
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
    let (key, manifest) = if encrypted {
        // Given up on: nothing was restored, and nothing is wrong.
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
        // What couldn't be opened is still the user's, and gone after this.
        None => true,
    };
    if !form::confirmed(backup::restore(&manifest, replaces)).await {
        return Ok(());
    }
    // Under a dialog that says how far it is, if the mail is in it. Stopped there,
    // nothing is restored, and nothing is wrong.
    let job = Job::new();
    follow(w, manifest.scope, backup::restoring_title(), &job);
    let (tell, told) = oneshot::channel();
    let (reached, staged) = oneshot::channel();
    shell::in_root(async move {
        let outcome = stage(file, key, job).await;
        // Nothing left to follow or to stop, whatever came of it: the window takes its
        // dialog down, if it is still there to.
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
            // Told in the window that asked, if it is still there: which half is
            // restored, and why the other isn't. The app starts again either way.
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

/// Asks for the passphrase of the encrypted backup `file` until one opens it, and gives
/// what it opened the file with and what the backup then says is in it; `None` if the
/// user gave up. The dialog stays open while a passphrase is tried (a second or so),
/// and says when it is wrong. The passphrase is tried here only: the key reads the file
/// from then on.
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

/// Stages the backup `file` for the app to start again with: what is staged, or `None`
/// if it was stopped; else why it couldn't be. Nothing changed in either.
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
