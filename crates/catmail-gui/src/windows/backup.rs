//! Backing up and restoring from the app: Settings › General, the sign-in page while
//! there is no account, and the main window when the mail data couldn't be opened. The
//! file is the engine's (`catmail_core::backup`), what the dialogs say
//! `catmail_frontend::settings::backup`'s.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use catmail_core::backup::{BackupOptions, StagedRestore, inspect};
use catmail_frontend::settings::backup;
use nsh_core::element::{pick_paths, pick_save_path};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};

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

/// Asks where to save a backup, then writes it there: what no server has, and the
/// settings.
pub fn back_up(w: Window) {
    if !begin(w) {
        return;
    }
    let dialog = SaveDialog::new()
        .file_name(backup::file_name())
        .filter(filter());
    let path = pick_save_path(dialog);
    w.spawn(async move {
        let written = async {
            let Some(path) = path.await.map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let options = BackupOptions {
                config_dir: shell::config_dir(),
                // The dialog asked before giving a file that is there.
                replace: true,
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
pub fn restore(w: Window) {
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
        let staged = match file {
            Some(file) => stage(file).await,
            None => Ok(Staged::No),
        };
        w.local::<Working>().set(Working(false));
        match staged {
            Ok(Staged::No) => {}
            Ok(Staged::Whole) => shell::restart_restored(),
            // Staged all the same: the app starts again whatever came of the settings,
            // once the user has read which of the two they have.
            Ok(Staged::WithoutSettings(e)) => {
                form::told(backup::settings_not_restored(&e)).await;
                shell::restart_restored();
            }
            Err(e) => report(w, i18n::key("error.restore"), e),
        }
    });
}

/// What came of a backup file picked to restore.
enum Staged {
    /// The user turned it down: nothing changed.
    No,
    /// Staged for the app to start again with, its settings written back.
    Whole,
    /// Staged, but its settings couldn't be written, for this reason.
    WithoutSettings(String),
}

/// Stages the backup `file` for the app to start again with, the user having agreed;
/// else why it couldn't be, nothing changed.
async fn stage(file: PathBuf) -> Result<Staged, String> {
    let gone = || "the app is quitting".to_owned();
    let manifest = {
        let file = file.clone();
        let read = off_thread(move || inspect(&file)).await;
        read.ok_or_else(gone)?.map_err(|e| e.to_string())?
    };
    let engine = engine::open();
    let replaces = match &engine {
        Some(client) => {
            let accounts = client.list_accounts().await;
            !accounts.map_err(|e| e.to_string())?.is_empty()
        }
        // What couldn't be opened is still the user's, and gone after this.
        None => true,
    };
    if !form::confirmed(backup::restore(&manifest, replaces)).await {
        return Ok(Staged::No);
    }
    let staged = match engine {
        Some(client) => client.stage_restore(file).await,
        None => {
            let builder = engine::restorer().ok_or_else(gone)?;
            let staged = off_thread(move || builder.stage_restore(&file)).await;
            staged.ok_or_else(gone)?
        }
    };
    let staged = staged.map_err(|e| e.to_string())?;
    Ok(match write_settings(staged).await {
        Ok(()) => Staged::Whole,
        Err(e) => Staged::WithoutSettings(e),
    })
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
    let written = written.ok_or_else(|| "the app is quitting".to_owned())?;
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
