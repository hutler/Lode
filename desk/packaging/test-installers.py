"""Exercise the published in-app Windows upgrade on a disposable release runner."""

import faulthandler
import hashlib
import os
import subprocess
import sys
import time
import winreg
from pathlib import Path

import win32api
import win32con
import win32gui
import win32process

ROOT = Path(os.environ["RUNNER_TEMP"]) / "lode-acceptance"
VERSION = os.environ["DESK_VERSION"]


def log(message):
    print(message, flush=True)


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def registered():
    with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, r"lode\shell\open\command") as key:
        cmd = winreg.QueryValue(key, None)
    return Path(cmd.split('"')[1] if cmd.startswith('"') else cmd.split(" %")[0])


def windows():
    rows = []

    def collect(hwnd, _):
        if win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd).startswith("Lode Desk"):
            rows.append((win32process.GetWindowThreadProcessId(hwnd)[1], hwnd))

    win32gui.EnumWindows(collect, None)
    return rows


def wait(desc, read, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        val = read()
        if val:
            return val
        time.sleep(0.5)
    raise RuntimeError(f"Timed out: {desc}; Desk windows: {windows()}")


def use_ui(hwnd):
    from pywinauto import Desktop
    from comtypes import COMError

    # Limit discovery to the installed client's own top-level window.
    win = Desktop(backend="uia").window(handle=hwnd).wrapper_object()
    last = None

    def snapshot():
        nonlocal last
        try:
            controls = win.descendants()
            labels = [(c.element_info.control_type, c.element_info.name) for c in controls]
            if labels != last:
                log(f"Desk {len(labels)} controls: {labels[:100]}")
                last = labels
                for c in controls:
                    if c.element_info.name in ("Error", "Update check", "Reason", "Message"):
                        try:
                            log(f"  {c.element_info.name} value: {c.get_value()}")
                        except Exception:
                            pass
            return controls
        except (COMError, OSError):
            return []

    def find(label):
        return next((c for c in snapshot() if c.element_info.control_type == "Button"
                     and c.element_info.name == label), None)

    def click(control):
        rect = control.rectangle()
        screen = ((rect.left + rect.right)//2, (rect.top + rect.bottom)//2)
        point = win32gui.ScreenToClient(hwnd, screen)
        log(f"Click {control.element_info.name!r} in window {hwnd}, rect {rect}, client point {point}")
        pos = win32api.MAKELONG(*point)
        for msg, key in [(win32con.WM_MOUSEMOVE, 0), (win32con.WM_LBUTTONDOWN, win32con.MK_LBUTTON),
                         (win32con.WM_LBUTTONUP, 0)]:
            win32gui.PostMessage(hwnd, msg, key, pos)

    offer = find("Install and restart")
    if not offer:
        click(wait("manual update check", lambda: find("Check for updates now"), 20))
        offer = wait("offer from the public update feed", lambda: find("Install and restart"), 45)
    click(offer)
    log("Sent the Install and restart click to Desk.")


def msiexec(*args):
    log(f"Windows Installer {args[0]} {Path(args[1]).name}")
    res = subprocess.run(["msiexec", *args, "/qn", "/norestart"], timeout=85)
    if res.returncode not in (0, 3010):
        raise RuntimeError(f"Windows Installer returned {res.returncode}")


def main():
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or os.environ["ACCEPTANCE_STAGE"] != "published":
        raise RuntimeError("Run on a disposable GitHub runner against the public release")
    ROOT.mkdir(exist_ok=True)
    pkgs = Path(os.environ["CANDIDATE_FILES"])
    msi = next(pkgs.glob("*.msi"))
    extract = ROOT / "expected"
    msiexec("/a", str(msi), "TARGETDIR=" + str(extract))
    expected = digest(next(extract.rglob("lode-desk.exe")))
    msiexec("/i", os.environ["PREVIOUS_MSI"])
    exe = registered().resolve()
    old_hash = digest(exe)
    assert old_hash != expected
    log(f"Starting installed baseline {exe}, sha256={old_hash}")
    env = dict(os.environ, SLINT_BACKEND="winit-software")
    env.pop("LODE_DESK_NO_UPDATE", None)
    env.pop("LODE_DESK_UPDATE_FEED", None)
    out = ROOT / "original.log"
    with out.open("w", encoding="utf-8") as file:
        old = subprocess.Popen([str(exe)], stdout=file, stderr=file, env=env)
    try:
        hwnd = wait("previous client window", lambda: next((h for p,h in windows() if p == old.pid), None), 25)
        log(f"Baseline PID {old.pid}, HWND {hwnd}, rectangle {win32gui.GetWindowRect(hwnd)}")
        log("Finding and clicking the update button")
        subprocess.run([sys.executable, "-u", __file__, "click", str(hwnd)], timeout=95, check=True)
        old.wait(timeout=55)
        log(f"Previous Desk exit={old.returncode}")
        assert old.returncode == 0
        new = wait("restarted client window", lambda: next((p for p,h in windows() if p != old.pid), None), 80)
        with win32api.OpenProcess(0x1000, False, new) as handle:
            import ctypes
            from ctypes import wintypes
            buf = ctypes.create_unicode_buffer(32768)
            size = wintypes.DWORD(len(buf))
            assert ctypes.windll.kernel32.QueryFullProcessImageNameW(wintypes.HANDLE(int(handle)), 0, buf, ctypes.byref(size))
        running = Path(buf.value).resolve()
        assert running == registered().resolve() == exe and digest(running) == expected
        log(f"PASS Install and restart: old PID {old.pid}; new PID {new}; installed Desk {VERSION} SHA-256 {expected}")
        hwnd = next(h for p,h in windows() if p == new)
        win32gui.PostMessage(hwnd, win32con.WM_CLOSE, 0, 0)
    finally:
        log(f"Old exit={old.poll()}, native windows={windows()}, installed SHA-256={digest(exe) if exe.exists() else None}")
        log(f"Old client log: {out.read_text(encoding='utf-8', errors='replace')[-2800:]}")
        upd = Path(os.environ["TEMP"]) / "lode-desk-update"
        if upd.is_dir():
            log(f"Updater staged: {[(p.name,p.stat().st_size) for p in upd.iterdir()]}")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        faulthandler.dump_traceback_later(25, repeat=True)
        use_ui(int(sys.argv[2]))
    else:
        main()

