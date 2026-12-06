//! Backing up and restoring from the app: Settings › General, and the sign-in page while
//! there is no account. The file is the engine's (`catmail_core::backup`), what the
//! dialogs say `catmail_frontend::settings::backup`'s.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use catmail_core::backup::{BackupOptions, inspect};
use catmail_frontend::settings::backup;
use nsh_core::element::{pick_paths, pick_save_path};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};

use crate::engine::client;
use crate::form;
use crate::shell::i18n::{self, Text};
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
/// replaces, puts it in place: the engine stages it, the settings are written back, and
/// the app starts again to open it.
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
            None => Ok(false),
        };
        w.local::<Working>().set(Working(false));
        match staged {
            Ok(true) => shell::restart_restored(),
            Ok(false) => {}
            Err((what, e)) => report(w, what, e),
        }
    });
}

/// Whether the backup `file` is staged for the app to start again with, the user having
/// agreed; else what failed, and why.
async fn stage(file: PathBuf) -> Result<bool, (Text, String)> {
    let failed = |e: String| (i18n::key("error.restore"), e);
    let manifest = {
        let file = file.clone();
        off_thread(move || inspect(&file))
            .await
            .ok_or_else(|| failed("the reader went away".into()))?
            .map_err(|e| failed(e.to_string()))?
    };
    let accounts = client().list_accounts().await;
    let replaces = !accounts.map_err(|e| failed(e.to_string()))?.is_empty();
    if !form::confirmed(backup::restore(&manifest, replaces)).await {
        return Ok(false);
    }
    let staged = client().stage_restore(file).await;
    let staged = staged.map_err(|e| failed(e.to_string()))?;
    let Some(dir) = shell::config_dir().filter(|_| staged.has_config()) else {
        return Ok(true);
    };
    // The mail store is staged whatever comes of the settings: the next start has it.
    let failed = |e: String| (i18n::key("error.restore_settings"), e);
    off_thread(move || {
        // The file is the backup's from here on, for the app that starts next.
        shell::stop_saving_settings();
        staged.write_config(&dir)
    })
    .await
    .ok_or_else(|| failed("the writer went away".into()))?
    .map_err(|e| failed(e.to_string()))?;
    Ok(true)
}

/// Says, once in the window the app came up with, that a backup took the place of what
/// the app had: the restart was for that.
pub fn tell_restored(w: Window, client: &catmail_core::MailClient) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if client.restored() && !TOLD.swap(true, Ordering::SeqCst) {
        notify(w, Level::Info, backup::restored());
    }
}
