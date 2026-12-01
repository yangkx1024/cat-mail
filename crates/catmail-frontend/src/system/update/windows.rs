//! Updates of the Windows app, as Velopack installed it (`Setup.exe`, per user, in
//! `%LocalAppData%\catmail`: `Update.exe` beside `current\`, the running version). The
//! app reads its signed feed ([`Feed`]) a minute after launch and every six hours, downloads
//! the new version when the user asks, and `Update.exe` puts it in place of `current\` once
//! the app has quit, then starts it. Not installed so (`cargo run`, an unpacked build),
//! there's nothing here to update. See docs/architecture/background.md.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use velopack::bundle::Manifest;
use velopack::constants::{
    HOOK_CLI_INSTALL, HOOK_CLI_OBSOLETE, HOOK_CLI_UNINSTALL, HOOK_CLI_UPDATED,
};
use velopack::locator::{LocationContext, auto_locate_app_manifest, find_latest_full_package};
use velopack::sources::UpdateSource;
use velopack::{
    UpdateCheck, UpdateInfo, UpdateManager, VelopackApp, VelopackAsset, VelopackAssetFeed,
};

use super::feed::Feed;
use super::{Error, Failure, Update};
use crate::system::registry;

/// The first check, a little after launch: not with everything else the app does then.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// Then: a release a day at most is told of the same day, and the feed isn't read much.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// `Update.exe` started this process, once it put a version in place: a launch that
/// installs what was downloaded ([`install_downloaded`]) doesn't try again if that failed.
static RESTARTED: AtomicBool = AtomicBool::new(false);

/// Velopack's part of a launch, first thing in `main`: `Update.exe` runs the app with an
/// argument of its own to tell it it was installed, updated or is being uninstalled (then
/// this does what that asks and ends the process). Nothing outside an installation.
///
/// Such a process ends here, before the app would open its log file: `open_log` opens it
/// first, so that what it does (taking away what the app wrote, at uninstalling) and what
/// Velopack says are in the file. Nothing holds the log then, but at the old version's
/// `--veloapp-obsolete`, which runs before `Update.exe` stops the app: its events go to
/// stderr only, as those of any launch that can't have the file.
///
/// Velopack would also install an update downloaded earlier right here, and start it
/// again: not before the app knows it's the only one running. `Update.exe` stops every
/// process run from the installation first, an app with a composer open in another
/// launch included. [`install_downloaded`] does it once the launch knows.
pub fn launching(open_log: impl FnOnce()) {
    if manager().is_none() {
        return;
    }
    // Velopack logs the arguments; the process ends with no `quitting` line.
    if is_hook() {
        open_log();
    }
    VelopackApp::build()
        .set_auto_apply_on_startup(false)
        // The id nsh gives the process and its toasts, which the Start menu's shortcut
        // carries too (`vpk pack --aumid`): Velopack's own would be `velopack.catmail`.
        .set_app_user_model_id(crate::APP_ID)
        .on_restarted(|_| RESTARTED.store(true, Ordering::SeqCst))
        .on_before_uninstall_fast_callback(|_| uninstalling())
        .run();
}

/// Whether `Update.exe` started this process for one of its hooks (installed, updated,
/// being replaced or uninstalled): what Velopack's `run` matches, the first argument
/// lowercased, with the version after it.
fn is_hook() -> bool {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next().and_then(|arg| arg.into_string().ok()) else {
        return false;
    };
    let first = first.to_ascii_lowercase();
    [
        HOOK_CLI_INSTALL,
        HOOK_CLI_UPDATED,
        HOOK_CLI_OBSOLETE,
        HOOK_CLI_UNINSTALL,
    ]
    .contains(&&*first)
        && args.next().is_some()
}

/// Installs the update downloaded earlier and not installed yet (the app quit some other
/// way than restarting into it), once this process has exited, and starts it with this
/// launch's arguments (`--background` at login): whether it will, and the launch should
/// end here. From the app's only instance, before the engine opens, once the log file is
/// open: it says, too, if `Update.exe` started this launch, having installed the update.
pub fn install_downloaded() -> bool {
    if RESTARTED.load(Ordering::SeqCst) {
        // Not from Velopack's hook, which runs before the log file opens. The file's
        // header has the version.
        tracing::info!("Update.exe installed this version and started it");
        return false;
    }
    match install_on_exit(std::env::args_os().skip(1).collect()) {
        Ok(Some(version)) => {
            tracing::info!(version, "installing the update downloaded");
            true
        }
        Ok(None) => false,
        // Left for a later launch, or the restart: the app stays ready to restart.
        Err(e) => {
            tracing::info!(error = %e, "not installing the update downloaded now");
            false
        }
    }
}

/// Whether restarting can install the update now: not while another process runs from
/// the installation (another data directory's app), which `Update.exe` would stop
/// without its composers saving. What to tell the user, if not. Before quitting.
pub fn can_restart() -> Result<(), Error> {
    if others_running() {
        return Err(Error(OTHERS_RUNNING.into()));
    }
    Ok(())
}

const OTHERS_RUNNING: &str = "Another copy of catmail is open. Quit it first: installing the update would close it \
     without saving.";

/// Whether another process runs from this installation's `current\`.
fn others_running() -> bool {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    super::running::others_in(&dir).unwrap_or_else(|e| {
        // Not known: installing could stop one, so it waits.
        tracing::warn!(error = %e, "couldn't list the processes");
        true
    })
}

/// Asks the watching thread to download the update it found.
pub struct Updates {
    install: Sender<()>,
}

impl Updates {
    pub fn install(&self) {
        let _ = self.install.send(());
    }
}

/// Checks for updates on a thread of its own (Velopack's calls block), from now until
/// the process ends, saying what there is.
pub fn watch(said: impl Fn(Option<Update>) + Send + 'static) -> Option<Updates> {
    let watcher = Watcher::new(manager()?, said);
    let (install, asked) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("updates".into())
        .spawn(move || watcher.run(asked));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "couldn't watch for updates");
        return None;
    }
    Some(Updates { install })
}

/// Installs the update downloaded, once this process has exited, and starts it: from a
/// process about to exit (the engine closed).
pub fn restart() -> Result<(), Error> {
    // Not `--background`: the user restarted from the main window.
    install_on_exit(Vec::new())?
        .map(drop)
        .ok_or_else(|| Error("There's no newer version to start here.".into()))
}

/// Has `Update.exe` install the update downloaded once this process has exited, and start
/// it with `args`: its version, or `None` if there is none.
fn install_on_exit(args: Vec<OsString>) -> Result<Option<String>, Error> {
    let Some(manager) = manager() else {
        return Ok(None);
    };
    let Some(update) = manager.get_update_pending_restart() else {
        return Ok(None);
    };
    // Again at the restart, since it was asked before quitting: one may have started.
    if others_running() {
        return Err(Error(OTHERS_RUNNING.into()));
    }
    manager
        .wait_exit_then_apply_updates(&update, false, true, args)
        .map_err(|e| Error(e.to_string()))?;
    Ok(Some(update.Version))
}

/// The installation's updates, `None` outside one. Made once: finding the installation
/// reads its manifest and writes a file to test the directory, each time.
fn manager() -> Option<UpdateManager> {
    static MANAGER: OnceLock<Option<UpdateManager>> = OnceLock::new();
    MANAGER
        .get_or_init(|| {
            // Asked first (Velopack logs an error for an executable it didn't install):
            // `Update.exe` is next to its `current\`.
            let installation = auto_locate_app_manifest(LocationContext::FromCurrentExe).ok()?;
            let source = Signed {
                feed: Feed::new(),
                packages: installation.get_packages_dir(),
            };
            UpdateManager::new(source, None, None)
                .inspect_err(|e| tracing::warn!(error = %e, "no updates"))
                .ok()
        })
        .clone()
}

/// What the watching thread knows.
struct Watcher {
    manager: UpdateManager,
    /// What there is, each time it may have changed: the same again, too.
    said: Box<dyn Fn(Option<Update>) + Send>,
    /// The update the last check found, until it's downloaded.
    found: Option<UpdateInfo>,
}

impl Watcher {
    fn new(manager: UpdateManager, said: impl Fn(Option<Update>) + Send + 'static) -> Self {
        Self {
            manager,
            said: Box::new(said),
            found: None,
        }
    }

    fn run(mut self, asked: Receiver<()>) {
        self.start();
        let mut next = Instant::now() + FIRST_CHECK;
        loop {
            match asked.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(()) => self.install(),
                Err(RecvTimeoutError::Timeout) => {
                    self.check();
                    next = Instant::now() + CHECK_EVERY;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// What there is before any check: an update downloaded earlier, still to install.
    fn start(&mut self) {
        if self.manager.get_update_pending_restart().is_some() {
            self.say(Some(Update::Ready));
        }
    }

    fn check(&mut self) {
        let info = match self.manager.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(info)) => *info,
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
                // An update offered, not downloaded, and gone from the feed: withdrawn. One
                // downloaded stays ready, and is installed as the app starts again.
                if self.found.take().is_some() {
                    tracing::info!("the update offered was withdrawn");
                    let ready = self.manager.get_update_pending_restart().is_some();
                    self.say(ready.then_some(Update::Ready));
                }
                return tracing::debug!("no update");
            }
            // Tried again at the next check: not the user's to act on.
            Err(e) => return tracing::warn!(error = %e, "couldn't check for updates"),
        };
        let version = info.TargetFullRelease.Version.clone();
        let downloaded = self
            .manager
            .get_update_pending_restart()
            .is_some_and(|pending| pending.Version == version);
        // Velopack downloads the deltas from `base`, the newest full package the
        // installation has, if there are any; else the full package.
        let base = info.BaseRelease.as_ref().map(|base| base.Version.as_str());
        let deltas = info.DeltasToTarget.len();
        tracing::info!(version, downloaded, base, deltas, "an update is out");
        self.found = (!downloaded).then_some(info);
        self.say(Some(if downloaded {
            Update::Ready
        } else {
            Update::Available
        }));
    }

    /// Downloads the update found, saying how far it is.
    fn install(&mut self) {
        let Some(info) = self.found.clone() else {
            return;
        };
        self.say(Some(Update::Installing(None)));
        let manager = self.manager.clone();
        let (progress, heard) = mpsc::channel::<i16>();
        let began = Instant::now();
        let done = thread::scope(|scope| {
            let info = &info;
            let manager = &manager;
            let downloading = scope.spawn(move || manager.download_updates(info, Some(progress)));
            // Until the download drops its sender.
            for percent in heard {
                let percent = percent.clamp(0, 100) as u8;
                self.say(Some(Update::Installing(Some(percent))));
            }
            downloading.join()
        });
        let took = began.elapsed();
        match done {
            Ok(Ok(())) => {
                tracing::info!(
                    version = info.TargetFullRelease.Version,
                    ?took,
                    "update downloaded"
                );
                self.found = None;
                self.say(Some(Update::Ready));
            }
            Ok(Err(e)) => {
                tracing::warn!(error = %e, ?took, "couldn't download the update");
                self.say(Some(Update::Failed(Failure::Other(e.to_string()))));
            }
            Err(_) => {
                tracing::error!("downloading the update panicked");
                let why = "something went wrong".to_owned();
                self.say(Some(Update::Failed(Failure::Other(why))));
            }
        }
    }

    fn say(&self, update: Option<Update>) {
        (self.said)(update);
    }
}

/// The feed and packages as Velopack reads them, from the signed feed.
struct Signed {
    feed: Feed,
    /// The installation's `packages\`, where Velopack keeps the full package it patches.
    packages: PathBuf,
}

impl UpdateSource for Signed {
    fn get_release_feed(
        &self,
        channel: &str,
        _app: &Manifest,
        _staged_user_id: &str,
    ) -> Result<VelopackAssetFeed, velopack::Error> {
        let feed = self.feed.releases(channel).map_err(other)?;
        let mut feed = serde_json::from_slice(&feed)?;
        // Without a package of its own, Velopack downloads the full one anyway.
        if let Some((_, base)) = find_latest_full_package(&self.packages) {
            deltas_from(&base.version.to_string(), &mut feed);
        }
        Ok(feed)
    }

    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        local_file: &Path,
        progress: Option<Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        self.feed
            .download(&asset.FileName, local_file, |percent| {
                if let Some(progress) = &progress {
                    let _ = progress.send(percent.into());
                }
            })
            .map_err(other)
    }
}

/// Leaves the feed's deltas only if they start from `base`, the newest full package the
/// installation has (the installed version's, or a newer one downloaded). A feed keeps the
/// last few versions, each with its delta from the one before
/// (`packaging/windows/update-windows-feed.sh`), and Velopack applies every delta newer
/// than its base without checking that the first starts from it: a base older than the
/// versions kept, or withdrawn from the feed, would be patched with the wrong deltas. It
/// downloads the full package instead.
fn deltas_from(base: &str, feed: &mut VelopackAssetFeed) {
    if feed.Assets.iter().any(|asset| asset.Version == base) {
        return;
    }
    let listed = feed.Assets.len();
    feed.Assets
        .retain(|asset| !asset.Type.eq_ignore_ascii_case("Delta"));
    if feed.Assets.len() < listed {
        tracing::info!(
            base,
            "the feed hasn't the full package's version; downloading the full package"
        );
    }
}

fn other(e: super::feed::FeedError) -> velopack::Error {
    velopack::Error::Other(e.to_string())
}

/// What uninstalling takes away besides the installation (Velopack deletes that, and the
/// Start menu's shortcut): what the app wrote to the registry, and the web views' profile
/// (`%LOCALAPPDATA%\<id>\WebView2`, a cache; nsh keeps the folder above it as the app's data,
/// as its own uninstaller does). Not the mail, settings or passwords, as macOS's Trash and
/// `flatpak uninstall` leave them: installing again finds the accounts. Within the 30
/// seconds Velopack gives, the process ends then.
fn uninstalling() {
    tracing::info!("uninstalling");
    if let Err(e) = crate::system::autostart::forget() {
        tracing::warn!(error = %e, "couldn't stop opening at login");
    }
    if let Err(e) = forget_toasts() {
        tracing::warn!(error = %e, "couldn't take the toasts' registration away");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let profile = Path::new(&local).join(crate::APP_ID).join("WebView2");
        if let Err(e) = std::fs::remove_dir_all(&profile)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "couldn't delete the web views' data");
        }
    }
}

/// The registration nsh writes for the app's toasts: the app id's key, and the COM class
/// it names, which starts the app when a toast is pressed. nsh takes them away only as
/// `run_app` starts with `--nsh-unregister` (longbridge/nsh#3714), and this hook runs
/// before `run_app`, in `main`; launching the app again from here would go through the
/// single instance and the downloaded update. So this removes the same keys, the class
/// read from the app id's `CustomActivator`, not worked out as nsh does.
fn forget_toasts() -> std::io::Result<()> {
    let app = format!(r"Software\Classes\AppUserModelId\{}", crate::APP_ID);
    if let Some(class) = registry::read_string(&app, "CustomActivator")? {
        // Only a class id: an empty or odd value would name all of `CLSID`, or another key.
        if is_class_id(&class) {
            registry::delete_tree(&format!(r"Software\Classes\CLSID\{class}"))?;
        }
    }
    registry::delete_tree(&app)
}

/// Whether `text` is a GUID as the registry writes one: `{8-4-4-4-12}` hex digits.
fn is_class_id(text: &str) -> bool {
    let Some(inner) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        return false;
    };
    let groups: Vec<&str> = inner.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use velopack::locator::VelopackLocatorConfig;

    use super::super::feed::testing::{key_pair, public, serve, serving, signed};
    use super::*;

    #[test]
    fn only_a_class_id_names_a_class() {
        assert!(is_class_id("{0A1B2C3D-4E5F-4A6B-8C7D-8E9F0A1B2C3D}"));
        for odd in [
            "",
            "{}",
            "0A1B2C3D-4E5F-4A6B-8C7D-8E9F0A1B2C3D",
            "{0A1B2C3D-4E5F-4A6B-8C7D-8E9F0A1B2C3}",
            r"{0A1B2C3D-4E5F-4A6B-8C7D-8E9F0A1B2C3D}\..",
            "{0A1B2C3D-4E5F-4A6B-8C7D-8E9F0A1B2CXD}",
        ] {
            assert!(!is_class_id(odd), "{odd:?}");
        }
    }

    /// An installation of version 0.1.0 in a directory of the test's own, as Setup.exe
    /// lays one out: `Update.exe` (here empty) next to `current\`, whose `sq.version` is the
    /// package's manifest.
    struct Installation {
        _dir: tempfile::TempDir,
        locator: VelopackLocatorConfig,
    }

    impl Installation {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("catmail");
            let current = root.join("current");
            std::fs::create_dir_all(&current).unwrap();
            std::fs::write(root.join("Update.exe"), b"").unwrap();
            std::fs::write(current.join("sq.version"), nuspec("0.1.0")).unwrap();
            let locator = VelopackLocatorConfig {
                UpdateExePath: root.join("Update.exe"),
                PackagesDir: root.join("packages"),
                ManifestPath: current.join("sq.version"),
                CurrentBinaryDir: current,
                RootAppDir: root,
                IsPortable: false,
            };
            Self { _dir: dir, locator }
        }

        fn packages(&self) -> &Path {
            &self.locator.PackagesDir
        }
    }

    fn nuspec(version: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd">
  <metadata>
    <id>catmail</id>
    <version>{version}</version>
    <title>catmail</title>
    <authors>catmail</authors>
    <description>catmail</description>
    <mainExe>catmail-gui.exe</mainExe>
    <channel>win-x64</channel>
  </metadata>
</package>"#
        )
    }

    /// A full package of `version`: the manifest is what Velopack reads of it here.
    fn package(version: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("catmail.nuspec", options).unwrap();
        zip.write_all(nuspec(version).as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// The feed of the channel, listing `package` as version 0.2.0.
    fn feed_of(package: &[u8]) -> Vec<u8> {
        let sha256 = ring::digest::digest(&ring::digest::SHA256, package);
        let feed = serde_json::json!({ "Assets": [{
            "PackageId": "catmail",
            "Version": "0.2.0",
            "Type": "Full",
            "FileName": PACKAGE,
            "SHA1": "",
            "SHA256": hex::encode(sha256),
            "Size": package.len(),
        }]});
        serde_json::to_vec(&feed).unwrap()
    }

    const PACKAGE: &str = "catmail-0.2.0-win-x64-full.nupkg";

    /// What a watcher said, in order.
    type Heard = std::sync::Arc<std::sync::Mutex<Vec<Option<Update>>>>;

    /// A watcher of `installation`, whose feed lists version 0.2.0 as `listed`, signed
    /// with `signer`, and whose server has `served` for it; it reads the feed with `key`.
    fn watching(
        installation: &Installation,
        listed: &[u8],
        served: Vec<u8>,
        signer: &ring::signature::Ed25519KeyPair,
        key: [u8; 32],
    ) -> (Watcher, Heard) {
        let feed = signed("win-x64", &feed_of(listed), signer);
        let base = serve(feed.into_iter().chain([(PACKAGE.to_owned(), served)]));
        watcher_of(installation, base, key)
    }

    /// A watcher of `installation`, reading the feed at `base` with `key`.
    fn watcher_of(installation: &Installation, base: String, key: [u8; 32]) -> (Watcher, Heard) {
        let source = Signed {
            feed: Feed::at(base, key),
            packages: installation.packages().to_owned(),
        };
        let manager = UpdateManager::new(source, None, Some(installation.locator.clone())).unwrap();
        let heard = Heard::default();
        let said = {
            let heard = heard.clone();
            move |update| heard.lock().unwrap().push(update)
        };
        (Watcher::new(manager, said), heard)
    }

    #[test]
    fn an_update_in_the_feed_is_downloaded_to_install_at_the_restart() {
        let installation = Installation::new();
        let (pair, package) = (key_pair(), package("0.2.0"));
        let key = public(&pair);
        let (mut watcher, heard) = watching(&installation, &package, package.clone(), &pair, key);
        watcher.start();
        watcher.check();
        assert_eq!(heard.lock().unwrap().as_slice(), [Some(Update::Available)]);

        watcher.install();
        assert_eq!(heard.lock().unwrap()[1], Some(Update::Installing(None)));
        assert_eq!(heard.lock().unwrap().last(), Some(&Some(Update::Ready)));
        let downloaded = installation.packages().join(PACKAGE);
        assert_eq!(std::fs::read(downloaded).unwrap(), package);
        // Checked again, it's the one downloaded: still ready, nothing to download.
        watcher.check();
        assert_eq!(heard.lock().unwrap().last(), Some(&Some(Update::Ready)));
        assert!(watcher.found.is_none());

        // The next launch knows it's there, to install.
        let (mut next, heard) = watching(&installation, &package, package.clone(), &pair, key);
        next.start();
        assert_eq!(heard.lock().unwrap().as_slice(), [Some(Update::Ready)]);
        let pending = next.manager.get_update_pending_restart().unwrap();
        assert_eq!(pending.Version, "0.2.0");
    }

    #[test]
    fn an_update_withdrawn_before_it_is_downloaded_goes() {
        let installation = Installation::new();
        let (pair, package) = (key_pair(), package("0.2.0"));
        let feed = signed("win-x64", &feed_of(&package), &pair);
        let server = serving(feed.into_iter().chain([(PACKAGE.to_owned(), package)]));
        let (mut watcher, heard) = watcher_of(&installation, server.base.clone(), public(&pair));
        watcher.check();
        assert_eq!(heard.lock().unwrap().as_slice(), [Some(Update::Available)]);

        server.put(signed("win-x64", br#"{"Assets":[]}"#, &pair));
        watcher.check();
        assert_eq!(heard.lock().unwrap().last(), Some(&None));
        // Nothing left to download.
        watcher.install();
        assert_eq!(heard.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_feed_not_signed_so_finds_nothing() {
        let installation = Installation::new();
        let (pair, other, package) = (key_pair(), key_pair(), package("0.2.0"));
        let (mut watcher, heard) = watching(
            &installation,
            &package,
            package.clone(),
            &other,
            public(&pair),
        );
        watcher.check();
        watcher.install();
        assert!(heard.lock().unwrap().is_empty());
    }

    #[test]
    fn a_package_unlike_the_feed_fails_to_install() {
        let installation = Installation::new();
        let pair = key_pair();
        let (mut watcher, heard) = watching(
            &installation,
            &package("0.2.0"),
            package("0.3.0"),
            &pair,
            public(&pair),
        );
        watcher.check();
        watcher.install();
        let heard = heard.lock().unwrap();
        assert!(
            matches!(heard.last(), Some(Some(Update::Failed(Failure::Other(_))))),
            "{heard:?}"
        );
        assert!(watcher.manager.get_update_pending_restart().is_none());
    }

    #[test]
    fn deltas_are_taken_only_from_a_package_the_feed_has() {
        // 0.2.0 and 0.3.0, each with its delta from the version before.
        let asset = |version: &str, kind: &str| {
            let file = format!("catmail-{version}-win-x64-{}.nupkg", kind.to_lowercase());
            serde_json::json!({
                "PackageId": "catmail", "Version": version, "Type": kind,
                "FileName": file, "SHA1": "", "SHA256": "", "Size": 1,
            })
        };
        let assets = [
            ("0.3.0", "Full"),
            ("0.3.0", "Delta"),
            ("0.2.0", "Full"),
            ("0.2.0", "Delta"),
        ];
        let assets = assets.map(|(version, kind)| asset(version, kind));
        let feed = serde_json::to_vec(&serde_json::json!({ "Assets": assets })).unwrap();
        let deltas = |installation: &Installation| {
            let pair = key_pair();
            let base = serve(signed("win-x64", &feed, &pair));
            let (watcher, _) = watcher_of(installation, base, public(&pair));
            let UpdateCheck::UpdateAvailable(update) = watcher.manager.check_for_updates().unwrap()
            else {
                panic!("no update");
            };
            assert_eq!(update.TargetFullRelease.Version, "0.3.0");
            let deltas = update.DeltasToTarget.iter();
            deltas
                .map(|delta| delta.Version.clone())
                .collect::<Vec<_>>()
        };
        // The base a package of its own, as Setup.exe or the last update left it.
        let has = |installation: &Installation, version: &str| {
            std::fs::create_dir_all(installation.packages()).unwrap();
            let file = format!("catmail-{version}-win-x64-full.nupkg");
            std::fs::write(installation.packages().join(file), package(version)).unwrap();
        };

        let from_the_feed = Installation::new();
        has(&from_the_feed, "0.2.0");
        assert_eq!(deltas(&from_the_feed), ["0.3.0"]);
        // 0.2.0's delta starts from 0.1.0's package, not this one.
        let from_older = Installation::new();
        has(&from_older, "0.0.9");
        assert!(deltas(&from_older).is_empty());
    }

    #[test]
    fn a_test_run_is_no_installation() {
        // The test binary isn't in a Velopack installation: no updates, nothing to install.
        assert!(manager().is_none());
        assert!(watch(|_| {}).is_none());
        assert!(!install_downloaded());
        assert!(restart().is_err());
    }
}
