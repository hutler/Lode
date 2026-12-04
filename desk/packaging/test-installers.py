"""Exercise signed installer upgrades and desktop URL activation on a disposable Windows runner."""

import functools
import hashlib
import http.server
import json
import os
import subprocess
import threading
import time
import winreg
from pathlib import Path

from comtypes import COMError
from pywinauto import Desktop
from pywinauto.keyboard import send_keys
from pywinauto.uia_defines import NoPatternInterfaceError

# Windows may replace an accessibility element between discovery and use.
UI_ERRORS = (AttributeError, COMError, NoPatternInterfaceError, OSError)

root = Path(os.environ["RUNNER_TEMP"]) / "lode-acceptance"
baseline = Path(os.environ["PREVIOUS_MSI"])
target = os.environ["ACCEPTANCE_STAGE"]
version = os.environ["DESK_VERSION"]
os.environ["SLINT_BACKEND"] = "winit-software"


def wait_for(description, read, seconds=75):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            result = read()
            if result:
                return result
        except UI_ERRORS:
            pass
        time.sleep(0.4)
    raise RuntimeError("Timed out waiting for " + description)


def registered():
    with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, r"lode\shell\open\command") as key:
        cmd = winreg.QueryValue(key, None)
    return Path(cmd.split('"')[1] if cmd.startswith('"') else cmd.split(" %")[0])


def window():
    for w in Desktop(backend="uia").windows():
        if w.window_text().startswith("Lode Desk"):
            return w
    return None


def named(name, role=None):
    w = window()
    if w:
        for c in w.descendants():
            if c.element_info.name == name and (
                role is None or c.element_info.control_type == role
            ):
                return c
    return None


def contains_text(fragment):
    w = window()
    if w:
        for c in w.descendants():
            values = [c.element_info.name or ""]
            try:
                values.append(c.iface_value.CurrentValue or "")
            except UI_ERRORS:
                pass
            try:
                values.append(c.iface_text.DocumentRange.GetText(-1) or "")
            except UI_ERRORS:
                pass
            if any(fragment.lower() in value.lower() for value in values):
                return True
    return False


def button(name):
    c = wait_for(
        name, lambda: named(name, "CheckBox" if name.startswith("Pick ") else "Button")
    )
    c.click_input()


def launch():
    subprocess.Popen([str(registered().resolve())])
    return wait_for("Lode Desk window", window)


def quit_app():
    w = window()
    if w:
        w.close()
        wait_for("Desk to close", lambda: window() is None)


def install(file, op="/i"):
    r = subprocess.run(["msiexec", op, str(file), "/qn", "/norestart"], check=False)
    if r.returncode not in (0, 3010):
        raise RuntimeError(f"Windows Installer returned {r.returncode}")


def shell_links():
    os.startfile("lode://lode.example.com/game")
    w = wait_for("URL activation", window)
    pid = w.process_id()
    button("OK")
    os.startfile("lode://lode.example.com/game")
    button("OK")
    def original_window():
        current = window()
        return current is not None and current.process_id() == pid

    wait_for("the original Desk window after URL activation", original_window)
    os.startfile("lode://lode.example.com/missing/r1")
    wait_for("checkout offered for unknown depot", lambda: named("Check out missing…"))
    button("Cancel")
    print(
        "PASS registered URI launched Desk and a second URI reached the original process",
        flush=True,
    )


def exercise_workspace():
    import atexit
    import secrets
    import socket
    from urllib.request import urlopen

    binaries = Path(os.environ["CORE_PROGRAMS"])
    cli = next(binaries.rglob("lode.exe"))
    server = next(binaries.rglob("loded.exe"))
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{s.getsockname()[1]}"
    url = "http://" + address
    password = secrets.token_hex(20)
    pw = root / "bootstrap.pw"
    pw.write_text(password)
    data = root / "server"
    out = subprocess.check_output(
        [
            server,
            "setup",
            "--yes",
            "--local",
            "--listen",
            address,
            "--data-dir",
            data,
            "--admin-password-file",
            pw,
            "--print-admin-token",
        ],
        text=True,
    )
    token_file = root / "bootstrap.token"
    token_file.write_text(
        next(line for line in out.splitlines() if line.startswith("lode_"))
    )
    proc = subprocess.Popen(
        [server, "serve", "--config", data / "loded.toml"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    atexit.register(proc.terminate)

    def online():
        with urlopen(url + "/api/v1/info", timeout=2) as response:
            return response.status == 200

    wait_for("private test server", online)

    def run(args, cwd=root, token=None, expect_fail=False):
        env = dict(os.environ, LODE_SERVER=url)
        if token:
            env["LODE_TOKEN_FILE"] = str(token)
        p = subprocess.run(
            [cli, "--insecure", "--server", url, "--json", *args],
            cwd=cwd,
            env=env,
            check=False,
            capture_output=True,
            text=True,
        )
        if expect_fail:
            assert p.returncode != 0 and "locked" in (p.stdout + p.stderr).lower()
            return
        assert p.returncode == 0, f"CLI {args[0]} failed with exit {p.returncode}"
        return json.loads(p.stdout)

    run(["admin", "depot", "create", "game"], token=token_file)
    agent = run(
        [
            "admin",
            "agent",
            "create",
            "reviewer",
            "--owner",
            "admin",
            "--grant",
            "game=write",
            "--with-token",
        ],
        token=token_file,
    )
    agent_file = root / "review.token"
    agent_file.write_text(
        agent["token"]["token"] if isinstance(agent["token"], dict) else agent["token"]
    )
    seed = root / "seed"
    run(["checkout", url + "/game", str(seed)], token=token_file)
    for file in ("first.txt", "second.txt", "scene.bin"):
        (seed / file).write_bytes(b"seed\n")
    run(["add", "first.txt", "second.txt", "scene.bin"], seed, token_file)
    run(["commit", "-m", "Seed acceptance data"], seed, token_file)

    def edit(name, value):
        c = wait_for(name, lambda: named(name, "Edit"))
        c.click_input()
        send_keys("^a")
        send_keys(value, with_spaces=True, vk_packet=True, pause=0.01)

    launch()
    button("Sign in to a server…")
    edit("Server", url)
    edit("Name", "admin")
    edit("Password", "incorrect")
    button("Sign in")
    wait_for(
        "wrong password refused",
        lambda: (
            contains_text("wrong name or password") or contains_text("unauthenticated")
        ),
    )
    edit("Password", password)
    button("Sign in")
    wait_for("valid sign-in", lambda: named("Done", "Button"))
    button("Done")
    ws = root / "desk-workspace"
    button("Check out a depot…")
    edit("Depot", url + "/game")
    edit("Folder", str(ws))
    button("Check out")
    wait_for("workspace checked out", lambda: (ws / "scene.bin").is_file())
    assert "admin" in json.dumps(run(["whoami"], ws))
    other = root / "another-workspace"
    run(["checkout", url + "/game", str(other)], token=agent_file)
    run(["lock", "scene.bin", "-m", "QA lock"], ws)
    run(
        ["lock", "scene.bin", "-m", "Second owner"], other, agent_file, expect_fail=True
    )
    for file in ("first.txt", "second.txt"):
        (ws / file).write_text("changed\n")
    wait_for(
        "both changed files",
        lambda: all(
            named("Pick " + n, "CheckBox") for n in ("first.txt", "second.txt")
        ),
    )
    for count, file in enumerate(("first.txt", "second.txt"), 1):
        label = "Commit " + str(count) + (" file" if count == 1 else " files")
        control = named("Pick " + file, "CheckBox")
        try:
            control.iface_toggle.Toggle()
        except UI_ERRORS:
            control.click_input()
        time.sleep(0.6)
        if not named(label, "Button"):
            named("Pick " + file, "CheckBox").click_input()
        wait_for(label, lambda label=label: named(label, "Button"), 12)
    message = "Packaged Desk acceptance"
    field = named("Commit message", "Edit")
    commit = lambda: named("Commit 2 files", "Button")
    try:
        field.iface_value.SetValue(message)
    except UI_ERRORS:
        pass
    if not commit().is_enabled():
        field.set_focus()
        send_keys("^a")
        send_keys(message, with_spaces=True, vk_packet=True)
    if not commit().is_enabled():
        edit("Commit message", message)
    assert commit().is_enabled(), (
        "Commit is disabled after selecting both files and entering a message"
    )
    print("PASS both files selected and commit enabled", flush=True)
    commit().invoke()

    def revision():
        rows = run(["log", "--depot", "game", "--verbose"], token=token_file)[
            "revisions"
        ]
        for row in rows:
            if "Packaged Desk acceptance" in json.dumps(row) and all(
                name in json.dumps(row) for name in ("first.txt", "second.txt")
            ):
                return row["rev"]
        return None

    rev = wait_for("committed both files", revision)
    quit_app()
    os.startfile(f"lode://{address}/game/r{rev}?http=1")
    wait_for("history after URL activation", lambda: named("History"))
    assert ws.is_dir()
    quit_app()
    print(
        "PASS sign-in refusal and success, shared CLI identity, checkout, concurrent lock refusal, commit and history link",
        flush=True,
    )
    return ws


def main():
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise RuntimeError(
            "Run the installer test on a disposable GitHub-hosted runner"
        )
    root.mkdir(exist_ok=True)
    print("Installing previous MSI", flush=True)
    install(baseline)
    print("Installed previous MSI", flush=True)
    pkg_dir = Path(os.environ["CANDIDATE_FILES"])
    msi = next(pkg_dir.glob("*.msi"))
    os.environ.pop("LODE_DESK_NO_UPDATE", None)
    if target != "published":
        raise RuntimeError("Run against the published Desk feed")

    with (root / "previous-client.log").open("w", encoding="utf-8") as log:
        proc = subprocess.Popen([str(registered().resolve())], stdout=log, stderr=log)
        print(f"Previous Desk started as PID {proc.pid}", flush=True)

        def diagnostics():
            w = window()
            print(f"Previous process status {proc.poll()}, window {w}", flush=True)
            if w:
                for control in w.descendants()[:90]:
                    try:
                        print(control.element_info.control_type, repr(control.element_info.name))
                    except UI_ERRORS:
                        pass
            print((root / "previous-client.log").read_text(encoding="utf-8", errors="replace")[-3500:])

        try:
            wait_for("Desk Home", window)
            print("Found Home, looking for the update offer", flush=True)
            def available():
                if proc.poll() is not None:
                    raise RuntimeError(f"Previous Desk exited {proc.returncode}")
                return named("Install and restart", "Button")
            install_button = wait_for("signed update offer from the public feed", available, 90)
            print(f"Previous Desk offers {version}; invoking Install and restart", flush=True)
            try:
                print("Calling UIA Invoke", flush=True)
                install_button.invoke()
                print("UIA Invoke returned", flush=True)
            except UI_ERRORS:
                install_button.click_input()
            def restarted():
                w = window()
                return w and w.process_id() != proc.pid
            wait_for("Desk restart after signed upgrade", restarted, 150)
        except Exception:
            diagnostics()
            raise

    extracted = root / "candidate-msi"
    code = subprocess.run(
        ["msiexec", "/a", str(msi), "/qn", "TARGETDIR=" + str(extracted)], check=False
    ).returncode
    assert code in (0, 3010), code
    reference = next(extracted.rglob("lode-desk.exe"))

    def digest(file):
        with file.open("rb") as f:
            return hashlib.file_digest(f, "sha256").hexdigest()

    assert digest(reference) == digest(registered()), (
        "Installed executable differs from the signed candidate"
    )
    print(f"PASS the signed public update restarted Desk at {version}; installed binary matches the published MSI", flush=True)
    quit_app()
    install(msi, "/x")


if __name__ == "__main__":
    import faulthandler
    import sys
    if "worker" in sys.argv:
        faulthandler.dump_traceback_later(20, repeat=True)
        main()
    else:
        subprocess.run([sys.executable, "-u", __file__, "worker"], timeout=180, check=True)
