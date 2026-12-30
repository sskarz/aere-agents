# Added for Aere Agents.
"""Starts the built app on a Mac with made-up chats, takes a picture of each of its pages, says what a screen reader is told of
them, and what the app uses at rest.

    python look.py <Agentloft.app> <scratch folder> <folder for the pictures>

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

import reader

APP, SCRATCH, PICTURES = (os.path.abspath(path) for path in sys.argv[1:4])
APP = os.path.join(APP, "Contents", "MacOS")

# The probe's line to the engine; it reads its own arguments when it is loaded.
sys.argv = ["probe.py", os.path.join(APP, "agentloftd"), SCRATCH]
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


def look(name, hook):
    env = {"PATH": os.environ["PATH"], "HOME": os.path.join(SCRATCH, "person"), "USER": "person", "SHELL": "/bin/zsh", "TMPDIR": os.environ.get("TMPDIR", "/tmp")}
    env.update(AGENTLOFT_HOME=probe.HOME, AGENTLOFT_FAKE_DEVICES="1", AGENTLOFT_DEV_TAB=hook)
    with open(os.path.join(SCRATCH, f"app-{name}.log"), "wb") as log:
        app = psutil.Popen([os.path.join(APP, "agentloft")], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=SCRATCH)
    try:
        began = time.monotonic()
        seen = {"window_after_seconds": round(time.monotonic() - began, 2) if probe.until(30, lambda: windows(app.pid)) else None}
        time.sleep(8)
        for number, window in enumerate(windows(app.pid)):
            path = os.path.join(PICTURES, name + (f"-{number + 1}" if number else "") + ".png")
            subprocess.run(["screencapture", "-x", "-o", "-l", str(window), path], check=False)
        seen["is_running"] = app.is_running() and app.status() != psutil.STATUS_ZOMBIE
        if name == "chat":
            seen["at_rest"] = probe.cost(app, 30)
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
        return seen
    finally:
        app.send_signal(signal.SIGTERM)
        psutil.wait_procs([app], timeout=10)
        if app.is_running():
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
        subprocess.run(["screencapture", "-x", os.path.join(PICTURES, "whole-screen.png")], check=False)
    finally:
        engine.kill()
        print(json.dumps({**saw, "wrong": wrong}, indent=2), flush=True)
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
