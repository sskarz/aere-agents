# Added for Aere Agents.
"""Starts the built app on a Mac with made-up chats, takes a picture of each of its pages, says what a screen reader is told of
them, and what the app uses at rest.

    python look.py "<Aere Agents.app>" <scratch folder> <folder for the pictures>

Only the stand-in agent ("fake") is used, never a real account, and nobody's own data: its home is in the scratch folder.
"""

import importlib.util
import json
import os
import signal
import subprocess
import sys
import time

import psutil
import Quartz
from AppKit import NSRunningApplication

import reader

APP, SCRATCH, PICTURES = (os.path.abspath(path) for path in sys.argv[1:4])
APP = os.path.join(APP, "Contents", "MacOS")

# The probe's line to the engine; it reads its own arguments when it is loaded.
sys.argv = ["probe.py", os.path.join(APP, "aere-agentsd"), SCRATCH]
_spec = importlib.util.spec_from_file_location("probe", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "probe", "probe.py"))
probe = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(probe)

PAGES = {
    "chat": "",
    "message-box": "type:Look at the login page",
    "new-chat": "newchat",
    "project": "project:Bakery site",
    "project-settings": "projectsettings:Bakery site|General",
    "marketplace": "marketplace:Bakery site",
    "new-project": "newproject",
    "command-bar": "palette:",
    "settings-general": "settings:general",
    "settings-agents": "settings:agents",
    "settings-plugins": "settings:plugins",
    "settings-machines": "settings:machines",
}
SAID = [
    ("Bakery site", "Fix the login page on Safari", ["Fix the login page on Safari", "And on the iPhone?"]),
    ("Bakery site", "Which plan is best?", ["plan the move to the new shop"]),
    ("Bakery site", "May it run this?", ["please approve this"]),
    ("Bakery site", "A question", ["ask me a question"]),
    ("Notes", "Shorten the welcome mail", ["## Welcome\n\nA **short** mail with a list:\n\n- one\n- two\n\n```rust\nfn main() {}\n```"]),
]


def seed():
    line = probe.Line()
    projects = {}
    for project, title, messages in SAID:
        if project not in projects:
            folder = os.path.join(SCRATCH, "person", project)
            os.makedirs(folder, exist_ok=True)
            projects[project] = line.ask("add_project", path=folder)["project"]["id"]
        chat = line.ask("create_thread", project_id=projects[project], harness="fake")["thread"]["id"]
        for message in messages:
            line.ask("send_message", thread_id=chat, text=message)
            probe.until(15, lambda: line.thread(chat)["thread"]["status"] != "running")
        line.ask("rename_thread", thread_id=chat, title=title)
    line.close()


def windows(pid):
    """The app's windows that can be seen, the biggest first (a menu or a sheet can be one of its own)."""
    every = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
    own = [one for one in every if one["kCGWindowOwnerPID"] == pid and one["kCGWindowLayer"] == 0]
    size = lambda one: one["kCGWindowBounds"]["Width"] * one["kCGWindowBounds"]["Height"]
    return [one["kCGWindowNumber"] for one in sorted(own, key=size, reverse=True) if size(one) > 40000]


def does(pid):
    """What its main thread was at while nobody touched it: how often each thing was seen, a thousand looks a second."""
    path = os.path.join(SCRATCH, "sample.log")
    subprocess.run(["sample", str(pid), "10", "-mayDie", "-file", path], check=False, capture_output=True)
    if not os.path.exists(path):
        return None
    with open(path, encoding="utf-8", errors="replace") as file:
        graph = file.read().partition("Call graph:")[2].partition("Total number in stack")[0]
    # (The main thread comes first.)
    return [line.rstrip() for line in graph.splitlines() if line.strip()][:240]


def bounds(window):
    of = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionIncludingWindow, window)
    return dict(of[0]["kCGWindowBounds"]) if of else None


def presses(kind, at):
    event = Quartz.CGEventCreateMouseEvent(None, kind, at, Quartz.kCGMouseButtonLeft)
    Quartz.CGEventPost(Quartz.kCGHIDEventTap, event)
    time.sleep(0.03)


def types(key):
    """A key with Command."""
    for down in (True, False):
        event = Quartz.CGEventCreateKeyboardEvent(None, key, down)
        Quartz.CGEventSetFlags(event, Quartz.kCGEventFlagMaskCommand)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, event)
        time.sleep(0.05)
    time.sleep(1.5)


def by_hand(pid):
    """The window moved by its top, then Command-H and Command-M. (Nobody else uses that Mac. Where it lets no program press anything,
    nothing happens: this only says what came of it.)"""
    (window, *_) = windows(pid) or [None]
    if window is None:
        return None
    was = bounds(window)
    x, y = was["X"] + was["Width"] * 0.6, was["Y"] + 8
    presses(Quartz.kCGEventMouseMoved, (x, y))
    presses(Quartz.kCGEventLeftMouseDown, (x, y))
    for step in range(1, 21):
        presses(Quartz.kCGEventLeftMouseDragged, (x + 3 * step, y + 2 * step))
    presses(Quartz.kCGEventLeftMouseUp, (x + 60, y + 40))
    time.sleep(0.5)
    now = bounds(window)
    said = {"window_moved": [now["X"] - was["X"], now["Y"] - was["Y"]]}
    for name, key in (("hides", 4), ("minimizes", 46)):
        types(key)
        said[name] = not windows(pid)
        app = NSRunningApplication.runningApplicationWithProcessIdentifier_(pid)
        if app:
            app.unhide()
            app.activateWithOptions_(3)
        time.sleep(1)
    return said


def look(name, hook):
    env = {"PATH": os.environ["PATH"], "HOME": os.path.join(SCRATCH, "person"), "USER": "person", "SHELL": "/bin/zsh", "TMPDIR": os.environ.get("TMPDIR", "/tmp")}
    env.update(AERE_AGENTS_HOME=probe.HOME, AERE_AGENTS_FAKE_DEVICES="1", AERE_AGENTS_DEV_TAB=hook)
    with open(os.path.join(SCRATCH, f"app-{name}.log"), "wb") as log:
        app = psutil.Popen([os.path.join(APP, "aere-agents")], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=SCRATCH)
    try:
        began = time.monotonic()
        seen = {"window_after_seconds": round(time.monotonic() - began, 2) if probe.until(30, lambda: windows(app.pid)) else None}
        time.sleep(8)
        for number, window in enumerate(windows(app.pid)):
            path = os.path.join(PICTURES, name + (f"-{number + 1}" if number else "") + ".png")
            subprocess.run(["screencapture", "-x", "-o", "-l", str(window), path], check=False)
        seen["is_running"] = app.is_running() and app.status() != psutil.STATUS_ZOMBIE
        if name == "chat":
            # (By then Cue sleeps and the caret stands still.)
            time.sleep(15)
            seen["at_rest"] = probe.cost(app, 30)
            seen["does_at_rest"] = does(app.pid)
        # (After what it uses at rest: from here on the app has a reader.)
        if reader.may():
            reader.comes(app.pid)
            time.sleep(2)
            lines, seen["reader_wrong"] = reader.tells(app.pid)
            seen["reader_lines"] = len(lines)
            with open(os.path.join(PICTURES, f"{name}.reader.txt"), "w") as file:
                file.write("\n".join(lines))
            if name == "chat":
                seen["at_rest_with_a_reader"] = probe.cost(app, 30)
        if name == "chat":
            try:
                seen["by_hand"] = by_hand(app.pid)
            except Exception as why:
                seen["by_hand"] = repr(why)
        return seen
    finally:
        app.send_signal(signal.SIGTERM)
        psutil.wait_procs([app], timeout=10)
        if app.is_running():
            app.kill()


def marks(pid):
    """The app's own place in the menu bar."""
    every = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
    return [one for one in every if one["kCGWindowOwnerPID"] == pid and one["kCGWindowLayer"] == Quartz.CGWindowLevelForKey(Quartz.kCGStatusWindowLevelKey)]


def screen(name):
    subprocess.run(["screencapture", "-x", os.path.join(PICTURES, f"{name}.png")], check=False)


def closed(engine):
    """Quit with Command-Q while agents work and wait: the app has to go on in the menu bar, come back as it was, and stop them all from
    there. (The last of all: the engine goes with it.)"""
    said = {}
    line = probe.Line()
    projects = line.ask("add_project", path=os.path.join(SCRATCH, "person", "Notes"))["project"]["id"]
    chat = line.ask("create_thread", project_id=projects, harness="fake")["thread"]["id"]
    line.ask("send_message", thread_id=chat, text="bgagents")
    env = {"PATH": os.environ["PATH"], "HOME": os.path.join(SCRATCH, "person"), "USER": "person", "SHELL": "/bin/zsh", "TMPDIR": os.environ.get("TMPDIR", "/tmp")}
    env.update(AERE_AGENTS_HOME=probe.HOME, AERE_AGENTS_FAKE_DEVICES="1", AERE_AGENTS_DEV_TAB="")
    with open(os.path.join(SCRATCH, "app-closed.log"), "wb") as log:
        app = psutil.Popen([os.path.join(APP, "aere-agents")], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=SCRATCH)
    this = lambda: NSRunningApplication.runningApplicationWithProcessIdentifier_(app.pid)
    is_there = lambda: app.is_running() and app.status() != psutil.STATUS_ZOMBIE
    try:
        said["window"] = bool(probe.until(30, lambda: windows(app.pid)))
        time.sleep(6)
        this().activateWithOptions_(3)
        time.sleep(1)
        types(12)
        said["mark"] = bool(probe.until(10, lambda: marks(app.pid)))
        said["no_window"] = not windows(app.pid)
        said["out_of_the_dock"] = bool(this()) and this().activationPolicy() == 1
        time.sleep(3)
        screen("closed")
        said["uses"] = probe.cost(app, 30)
        rows = reader.menu(app.pid, lambda: screen("closed-menu")) or []
        said["menu"] = rows
        said["menu_is_whole"] = {"Open Aere", "Quit and Stop Agents"} <= set(rows) and any(row.startswith("Answer ") for row in rows)
        # As the Dock, Spotlight or the Finder open an app that runs.
        subprocess.run(["open", os.path.dirname(os.path.dirname(APP))], check=False)
        said["comes_back"] = bool(probe.until(15, lambda: windows(app.pid)))
        time.sleep(4)
        screen("closed-back")
        said["no_mark_then"] = not marks(app.pid)
        said["in_the_dock_again"] = bool(this()) and this().activationPolicy() == 0
        # And by the mark itself.
        for _ in range(2):
            this().activateWithOptions_(3)
            time.sleep(1)
            types(12)
            probe.until(10, lambda: marks(app.pid))
            time.sleep(1)
            if "opens_from_the_menu" not in said:
                reader.menu(app.pid, lambda: None, "Open Aere")
                said["opens_from_the_menu"] = bool(probe.until(15, lambda: windows(app.pid)))
                time.sleep(3)
        reader.menu(app.pid, lambda: None, "Quit and Stop Agents")
        said["quits"] = bool(probe.until(10, lambda: not is_there()))
        said["the_engine_too"] = bool(probe.until(15, lambda: engine.poll() is not None))
        return said
    finally:
        if is_there():
            app.kill()


def main():
    os.makedirs(probe.HOME, exist_ok=True)
    os.makedirs(PICTURES, exist_ok=True)
    engine = probe.start()
    wrong = []
    saw = {"may_ask_as_a_reader": reader.may()}
    if not reader.may():
        wrong.append("this Mac lets nobody ask as a reader: that part wasn't looked at")
    try:
        seed()
        for name, hook in PAGES.items():
            saw[name] = look(name, hook)
            if not saw[name]["window_after_seconds"] or not saw[name]["is_running"]:
                wrong.append(name)
            elif not os.path.exists(os.path.join(PICTURES, f"{name}.png")):
                wrong.append(f"{name}: no picture")
            elif saw[name].get("reader_wrong"):
                wrong.append(f"{name}: a reader")
        screen("whole-screen")
        if reader.may():
            saw["closed"] = closed(engine)
            wrong.extend(f"closed: {what}" for what, is_so in saw["closed"].items() if not is_so)
    finally:
        if engine.poll() is None:
            engine.kill()
        print(json.dumps({**saw, "wrong": wrong}, indent=2), flush=True)
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
