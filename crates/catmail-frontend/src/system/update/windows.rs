//! Windows Velopack self-update integration.
//!
//! - Installed builds (`Setup.exe` in `%LocalAppData%\catmail` with `Update.exe` beside `current\`)
//!   poll the signed [`Feed`] one minute after launch and every six hours thereafter.
//! - Downloading stages updates in the background; `Update.exe` replaces `current\` and relaunches
//!   the app after it quits.
//! - Unpacked builds (`cargo run`) have no installation manifest and skip self-updating; see
//!   `docs/architecture/background.md`.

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

/// Delay before the first update check so startup stays responsive.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// Interval between subsequent update checks.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Set when `Update.exe` relaunched this process after applying an update so [`install_downloaded`] does not retry.
static RESTARTED: AtomicBool = AtomicBool::new(false);

/// Runs Velopack startup hooks early in `main` for installed builds.
///
/// When invoked by `Update.exe` for install, update, obsolete, or uninstall hooks, this function
/// opens the log file via `open_log`, handles the hook, and terminates the process. (`--veloapp-obsolete`
/// runs before `Update.exe` stops the app, so its logs go to stderr if another instance holds the log file.)
///
/// Automatic apply-on-startup is disabled here so [`install_downloaded`] can run only after confirming
/// this instance holds the single-instance lock and no other profiles are running from the directory.
pub fn launching(open_log: impl FnOnce()) {
    if manager().is_none() {
        return;
    }
    // Velopack logs hook arguments and exits without a `quitting` log entry.
    if is_hook() {
        open_log();
    }
    VelopackApp::build()
        .set_auto_apply_on_startup(false)
        // Match the Start menu shortcut AUMID (`vpk pack --aumid`) instead of Velopack's default `velopack.catmail`.
        .set_app_user_model_id(crate::APP_ID)
        .on_restarted(|_| RESTARTED.store(true, Ordering::SeqCst))
        .on_before_uninstall_fast_callback(|_| uninstalling())
        .run();
}

/// Returns `true` when the first CLI argument is a Velopack hook command accompanied by a version.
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

/// Applies any previously downloaded update on exit and relaunches with the current CLI arguments.
///
/// Returns `true` if an update was queued and the caller should exit immediately. Call this once
/// the single-instance lock is held and logs are open; also logs when `Update.exe` relaunched this process.
pub fn install_downloaded() -> bool {
    if RESTARTED.load(Ordering::SeqCst) {
        // Logged here instead of inside the hook, which runs before the log file opens.
        tracing::info!("Update.exe installed this version and started it");
        return false;
    }
    match install_on_exit(std::env::args_os().skip(1).collect()) {
        Ok(Some(version)) => {
            tracing::info!(version, "installing the update downloaded");
            true
        }
        Ok(None) => false,
        // Leave the update staged for a future launch or restart.
        Err(e) => {
            tracing::info!(error = %e, "not installing the update downloaded now");
            false
        }
    }
}

/// Returns `Err(Error::OthersRunning)` if another process is running from the installation directory.
pub fn can_restart() -> Result<(), Error> {
    if others_running() {
        return Err(Error::OthersRunning);
    }
    Ok(())
}

/// Returns `true` if another process is running from the installation's `current\` directory.
fn others_running() -> bool {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    super::running::others_in(&dir).unwrap_or_else(|e| {
        // Fail safe and block updates when process enumeration fails.
        tracing::warn!(error = %e, "couldn't list the processes");
        true
    })
}

/// Handle to trigger downloading a discovered update.
pub struct Updates {
    install: Sender<()>,
}

impl Updates {
    pub fn install(&self) {
        let _ = self.install.send(());
    }
}

/// Spawns a background thread that checks for updates and invokes `said` when status changes.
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

/// Applies a staged update on exit and relaunches the app; call only after the engine closes.
pub fn restart() -> Result<(), Error> {
    // Omit `--background` because the user triggered this restart from the main window.
    install_on_exit(Vec::new())?.map(drop).ok_or(Error::NoNewer)
}

/// Stages `Update.exe` to apply a pending update after this process exits and relaunches with `args`.
fn install_on_exit(args: Vec<OsString>) -> Result<Option<String>, Error> {
    let Some(manager) = manager() else {
        return Ok(None);
    };
    let Some(update) = manager.get_update_pending_restart() else {
        return Ok(None);
    };
    // Re-check before applying because another profile instance could have started during shutdown.
    if others_running() {
        return Err(Error::OthersRunning);
    }
    manager
        .wait_exit_then_apply_updates(&update, false, true, args)
        .map_err(|e| Error::Other(e.to_string()))?;
    Ok(Some(update.Version))
}

/// Returns the cached `UpdateManager` for the current installation, or `None` for unpacked builds.
fn manager() -> Option<UpdateManager> {
    static MANAGER: OnceLock<Option<UpdateManager>> = OnceLock::new();
    MANAGER
        .get_or_init(|| {
            // Locate the manifest first because `UpdateManager::new` logs an error for non-Velopack binaries.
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

/// State owned by the update watcher thread.
struct Watcher {
    manager: UpdateManager,
    /// Callback invoked whenever update status changes.
    said: Box<dyn Fn(Option<Update>) + Send>,
    /// Latest update discovered by the feed check until downloaded.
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

    /// Reports any update already staged from a previous session.
    fn start(&mut self) {
        if self.manager.get_update_pending_restart().is_some() {
            self.say(Some(Update::Ready));
        }
    }

    fn check(&mut self) {
        let info = match self.manager.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(info)) => *info,
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
                // Clear un-downloaded updates withdrawn from the feed; already-downloaded updates stay Ready.
                if self.found.take().is_some() {
                    tracing::info!("the update offered was withdrawn");
                    let ready = self.manager.get_update_pending_restart().is_some();
                    self.say(ready.then_some(Update::Ready));
                }
                return tracing::debug!("no update");
            }
            // Transient check failures retry silently on the next scheduled check.
            Err(e) => return tracing::warn!(error = %e, "couldn't check for updates"),
        };
        let version = info.TargetFullRelease.Version.clone();
        let downloaded = self
            .manager
            .get_update_pending_restart()
            .is_some_and(|pending| pending.Version == version);
        // Velopack selects delta packages from `base` when available, or falls back to the full package.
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

    /// Downloads the discovered update and reports progress percentages.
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
            // Drain progress updates until the download thread drops its sender.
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

/// Velopack `UpdateSource` backed by the signed [`Feed`].
struct Signed {
    feed: Feed,
    /// Installation `packages\` directory storing cached full packages for delta patching.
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
        // Velopack downloads the full package when no local base package exists.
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

/// Keeps delta packages only if `base` appears in the feed.
///
/// Velopack applies all deltas newer than `base` without verifying the chain starts at `base`,
/// so a missing or withdrawn base version would patch with the wrong deltas and must fall back
/// to downloading the full package.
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

/// Cleans up registry entries and WebView2 cache during uninstallation (within Velopack's 30 s hook limit).
/// Mail, settings, and passwords remain intact (matching macOS and Flatpak) so reinstalling preserves accounts.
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

/// Removes nsh toast notification registry keys (`AppUserModelId` and its `CustomActivator` CLSID).
/// Runs directly here instead of spawning `--nsh-unregister` because `main` would hit single-instance
/// and update checks before reaching `run_app`.
fn forget_toasts() -> std::io::Result<()> {
    let app = format!(r"Software\Classes\AppUserModelId\{}", crate::APP_ID);
    if let Some(class) = registry::read_string(&app, "CustomActivator")? {
        // Require a valid GUID so an empty or malformed value cannot delete parent registry keys.
        if is_class_id(&class) {
            registry::delete_tree(&format!(r"Software\Classes\CLSID\{class}"))?;
        }
    }
    registry::delete_tree(&app)
}

/// Returns `true` if `text` is a `{8-4-4-4-12}` registry GUID.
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

    /// Temporary Velopack installation layout (`Update.exe`, `current\sq.version`, `packages\`).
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

    /// Builds a minimal `.nupkg` archive containing `catmail.nuspec` for `version`.
    fn package(version: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("catmail.nuspec", options).unwrap();
        zip.write_all(nuspec(version).as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// Builds a release feed JSON payload listing `package` as version `0.2.0`.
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

    /// Ordered list of update states emitted by a test watcher.
    type Heard = std::sync::Arc<std::sync::Mutex<Vec<Option<Update>>>>;

    /// Creates a watcher backed by a mock feed serving `listed` signed with `signer` and verified with `key`.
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

    /// Creates a watcher targeting `base` and verifying the feed with `key`.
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
        // Re-checking after download keeps Ready without re-downloading.
        watcher.check();
        assert_eq!(heard.lock().unwrap().last(), Some(&Some(Update::Ready)));
        assert!(watcher.found.is_none());

        // A fresh watcher on the next launch reports Ready immediately.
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
        // Installing after withdrawal is a no-op.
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
        // Feed contains 0.2.0 and 0.3.0 with deltas from each preceding version.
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
        // Seed `packages\` with a local full package as Setup.exe or a prior update does.
        let has = |installation: &Installation, version: &str| {
            std::fs::create_dir_all(installation.packages()).unwrap();
            let file = format!("catmail-{version}-win-x64-full.nupkg");
            std::fs::write(installation.packages().join(file), package(version)).unwrap();
        };

        let from_the_feed = Installation::new();
        has(&from_the_feed, "0.2.0");
        assert_eq!(deltas(&from_the_feed), ["0.3.0"]);
        // Base 0.0.9 is absent from the feed, so 0.2.0's delta does not apply and all deltas are stripped.
        let from_older = Installation::new();
        has(&from_older, "0.0.9");
        assert!(deltas(&from_older).is_empty());
    }

    #[test]
    fn a_test_run_is_no_installation() {
        // Test binaries are not Velopack installations, so all update functions return empty or error.
        assert!(manager().is_none());
        assert!(watch(|_| {}).is_none());
        assert!(!install_downloaded());
        assert!(restart().is_err());
    }
}
