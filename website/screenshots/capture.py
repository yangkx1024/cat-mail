"""Takes the website's screenshots of catmail-gui (src/assets/screenshots/).

Run it in the `screenshots` dev shell, from anywhere in the repository:

    nix develop .#screenshots -c python3 website/screenshots/capture.py

Nothing of yours is read or shown. Each language gets temporary data, config and runtime
directories, and its own D-Bus session with a throwaway keyring. The accounts are on the
fake servers of `sample-servers` (catmail-testkit's example), which serve the sample mail
of spec.py; they are added with the real `catmail account add` and synced with `catmail
sync`, so the window is at rest. The real catmail-gui then runs in a headless sway at 2x
and is shot with grim once its picture stops changing.

The sample mail is dated back from now ("7 minutes ago", "yesterday"), so a run close to
midnight puts today's mail under yesterday.
"""
import argparse
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

import spec

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
# The screenshot's file name has the website's name of the language, not the app's.
FILES = {"zh-Hans": "zh", "zh-Hant": "zh-tw"}
# No service directories: nothing but what this script starts is on the bus.
BUS = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={path}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"""
# What would lead a program here to the desktop this runs on.
DESKTOP = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS",
           "HYPRLAND_INSTANCE_SIGNATURE", "NIRI_SOCKET")


def tool(name):
    path = shutil.which(name)
    if not path:
        sys.exit(f"{name} is not on PATH: run this in `nix develop .#screenshots`")
    return path


def build():
    """Builds what is shot, so that no stale binary is: a catmail-gui from before a
    language was added shows it in English."""
    cargo = [tool("cargo"), "build", "--manifest-path", os.path.join(REPO, "Cargo.toml")]
    subprocess.run(cargo + ["-p", "catmail-cli", "-p", "catmail-gui"], check=True)
    subprocess.run(cargo + ["-p", "catmail-testkit", "--example", "sample-servers"], check=True)
    meta = subprocess.run(
        [tool("cargo"), "metadata", "--format-version", "1", "--no-deps",
         "--manifest-path", os.path.join(REPO, "Cargo.toml")],
        check=True, capture_output=True, text=True)
    debug = os.path.join(json.loads(meta.stdout)["target_directory"], "debug")
    return {
        "cli": os.path.join(debug, "catmail"),
        "gui": os.path.join(debug, "catmail-gui"),
        "servers": os.path.join(debug, "examples", "sample-servers"),
    }


def wait_for(pred, what, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        found = pred()
        if found:
            return found
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {what}")


def capture_locale(bins, locale, out_dir, unfold):
    tmp = tempfile.mkdtemp(prefix=f"catmail-shot-{locale}-")
    procs = []
    try:
        run = os.path.join(tmp, "run")
        os.makedirs(run, mode=0o700)
        data, config = os.path.join(tmp, "data"), os.path.join(tmp, "config")
        os.makedirs(config)
        with open(os.path.join(config, "settings.json"), "w") as f:
            # Opening the mail keeps it unread, and nothing outlives the window.
            json.dump({"mark_read_on_open": False, "keep_running": False,
                       "notify_new_mail": False}, f)

        mail = spec.build_spec(locale)
        spec_file = os.path.join(tmp, "spec.json")
        with open(spec_file, "w") as f:
            json.dump(mail, f)
        servers = subprocess.Popen([bins["servers"], spec_file], stdout=subprocess.PIPE, text=True)
        procs.append(servers)
        ports = json.loads(servers.stdout.readline())

        env = {k: v for k, v in os.environ.items() if k not in DESKTOP}
        env.update(XDG_RUNTIME_DIR=run, XDG_DATA_HOME=os.path.join(tmp, "xdg-data"),
                   XDG_CONFIG_HOME=os.path.join(tmp, "xdg-config"),
                   XDG_CACHE_HOME=os.path.join(tmp, "xdg-cache"),
                   XDG_STATE_HOME=os.path.join(tmp, "xdg-state"),
                   CATMAIL_DATA_DIR=data, CATMAIL_CONFIG_DIR=config)
        bus = os.path.join(tmp, "bus.conf")
        with open(bus, "w") as f:
            f.write(BUS.format(path=os.path.join(run, "bus")))
        dbus = subprocess.Popen(
            [tool("dbus-daemon"), f"--config-file={bus}", "--nofork", "--print-address=1"],
            env=env, stdout=subprocess.PIPE, text=True)
        procs.append(dbus)
        env["DBUS_SESSION_BUS_ADDRESS"] = dbus.stdout.readline().strip()
        # The password is what makes it create a login keyring: with an empty one there is
        # none, and catmail has nowhere to keep the accounts' passwords.
        keyring = subprocess.Popen(
            [tool("gnome-keyring-daemon"), "--unlock", "--foreground", "--components=secrets",
             f"--control-directory={run}"],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, text=True)
        procs.append(keyring)
        keyring.stdin.write("sample")
        keyring.stdin.close()
        time.sleep(1.5)

        for account, email in (("gmail", spec.GMAIL), ("standard", spec.STUDIO)):
            added = subprocess.run(
                [bins["cli"], "account", "add", "--email", email, "--name", mail["me"],
                 "--imap-host", "127.0.0.1", "--imap-port", str(ports[f"{account}_imap"]),
                 "--imap-security", "plain",
                 "--smtp-host", "127.0.0.1", "--smtp-port", str(ports[f"{account}_smtp"]),
                 "--smtp-security", "plain", "--password-stdin"],
                env=env, input=spec.PASSWORD + "\n", capture_output=True, text=True)
            if added.returncode:
                raise RuntimeError(f"account add {email}: {added.stderr}{added.stdout}")
        # Synced before the window opens: no shot has the sync spinner in it.
        subprocess.run([bins["cli"], "sync"], env=env, check=True, capture_output=True, text=True)

        for appearance in ("light", "dark"):
            out = os.path.join(out_dir, f"preview-{FILES.get(locale, locale)}-{appearance}.png")
            shoot(bins, env, tmp, locale, appearance, unfold, out)
            print(f"{out}: {os.path.getsize(out)} bytes", flush=True)
    finally:
        for p in reversed(procs):
            p.terminate()
        for p in procs:
            p.wait(timeout=10)
        shutil.rmtree(tmp, ignore_errors=True)


def shoot(bins, env, tmp, locale, appearance, unfold, out):
    conf = os.path.join(tmp, "sway.conf")
    with open(conf, "w") as f:
        f.write("xwayland disable\noutput HEADLESS-1 resolution 2360x1480 scale 2\n"
                "default_border none\ndefault_floating_border none\n"
                "gaps inner 0\ngaps outer 0\n")
    sway_env = dict(env, WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1",
                    WLR_RENDERER="pixman")
    sway = subprocess.Popen([tool("sway"), "-c", conf], env=sway_env,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    gui = None
    try:
        runtime = env["XDG_RUNTIME_DIR"]
        sock = wait_for(lambda: [s for s in glob.glob(os.path.join(runtime, "wayland-*"))
                                 if not s.endswith(".lock")], "sway's socket")[0]
        gui_env = dict(sway_env, WAYLAND_DISPLAY=os.path.basename(sock), GDK_BACKEND="wayland",
                       GSK_RENDERER="cairo", WEBKIT_DISABLE_DMABUF_RENDERER="1",
                       WEBKIT_DISABLE_COMPOSITING_MODE="1", GTK_A11Y="none",
                       CATMAIL_GUI_LANGUAGE=locale, CATMAIL_GUI_APPEARANCE=appearance,
                       CATMAIL_GUI_OPEN="0")
        if unfold:
            gui_env["CATMAIL_GUI_UNFOLD"] = "1"
        log = os.path.join(tmp, f"gui-{appearance}.log")
        with open(log, "w") as f:
            gui = subprocess.Popen([bins["gui"]], env=gui_env, stdout=f, stderr=subprocess.STDOUT)

        # A fixed wait is either too short for the body's web view or wasted: shoot once a
        # second until three shots in a row are the same, and not before six seconds.
        start, last, same = time.time(), None, 0
        while same < 3 or time.time() - start < 6:
            if gui.poll() is not None:
                raise RuntimeError(f"catmail-gui exited: {open(log).read()}")
            if time.time() - start > 45:
                raise RuntimeError("the window never settled")
            time.sleep(1)
            if subprocess.run([tool("grim"), out], env=gui_env, capture_output=True).returncode:
                continue
            with open(out, "rb") as f:
                now = f.read()
            same = same + 1 if now == last else 0
            last = now
    finally:
        if gui:
            gui.terminate()
            try:
                gui.wait(timeout=5)
            except subprocess.TimeoutExpired:
                gui.kill()
        sway.terminate()
        sway.wait(timeout=5)
        # The next appearance's sway takes the same runtime directory.
        for s in (glob.glob(os.path.join(runtime, "wayland-*"))
                  + glob.glob(os.path.join(runtime, "sway-ipc.*"))):
            os.remove(s)


def main():
    known = spec.locales()
    parser = argparse.ArgumentParser(description="Take the website's screenshots of catmail-gui.")
    parser.add_argument("locales", nargs="*", metavar="LOCALE", default=known,
                        help=f"the app's languages to shoot (default: all of {' '.join(known)})")
    parser.add_argument("--out", default=os.path.join(REPO, "website", "src", "assets", "screenshots"),
                        help="where the PNGs go (default: the website's screenshots)")
    parser.add_argument("--unfold", action="store_true",
                        help="unfold the accounts in the sidebar (folded, the unified folders lead)")
    args = parser.parse_args()
    for locale in args.locales:
        if locale not in known:
            parser.error(f"no sample mail for {locale} in samples.json")
    for name in ("dbus-daemon", "gnome-keyring-daemon", "sway", "grim"):
        tool(name)

    bins = build()
    os.makedirs(args.out, exist_ok=True)
    # Each language is on its own servers, bus and compositor, so they run side by side.
    with ThreadPoolExecutor(max_workers=len(args.locales)) as pool:
        shots = [pool.submit(capture_locale, bins, locale, args.out, args.unfold)
                 for locale in args.locales]
        for shot in shots:
            shot.result()


if __name__ == "__main__":
    main()
