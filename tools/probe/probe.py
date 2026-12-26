"""Drives a running engine with its stand-in agent and no window: do chats and their waiting messages go on, does a restart
lose anything, and what does it cost while nothing happens?

    python -I probe.py <engine program> <scratch folder> [idle seconds]

Only the stand-in agent ("fake") is used, never a real account.
"""

import json
import os
import subprocess
import sys
import threading
import time

import psutil

PROGRAM, SCRATCH = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
IDLE = int(sys.argv[3]) if len(sys.argv) > 3 else 60
CHATS = 8
WINDOWS = os.name == "nt"
HOME = os.path.join(SCRATCH, "home")
RESULT = {"system": sys.platform}


def address():
    if not WINDOWS:
        return os.path.join(HOME, "run", "agentloftd.sock")
    number = 0xCBF29CE484222325
    for byte in HOME.lower().encode():
        number = ((number ^ byte) * 0x100000001B3) % 2**64
    return rf"\\.\pipe\agentloftd-{number:016x}"


class Line:
    """One connection. It asks, and says what came back; nothing else is read from it."""

    def __init__(self):
        for attempt in range(200):
            try:
                if WINDOWS:
                    self.pipe = open(address(), "r+b", buffering=0)
                    self.take, self.give = self.pipe.read, self.pipe.write
                else:
                    import socket

                    self.pipe = socket.socket(socket.AF_UNIX)
                    self.pipe.connect(address())
                    self.take, self.give = self.pipe.recv, self.pipe.sendall
                break
            except OSError:
                time.sleep(0.1)
        else:
            raise SystemExit("the engine never answered")
        self.number = 0
        self.say({"type": "hello", "protocol_version": 1, "client_kind": "test", "client_build": "probe"})
        assert self.hear()["type"] == "welcome"

    def say(self, message):
        body = json.dumps(message).encode()
        self.give(len(body).to_bytes(4, "big") + body)

    def exactly(self, count):
        got = b""
        while len(got) < count:
            more = self.take(count - len(got))
            if not more:
                raise SystemExit("the engine closed the line")
            got += more
        return got

    def hear(self):
        return json.loads(self.exactly(int.from_bytes(self.exactly(4), "big")))

    def ask(self, op, **fields):
        self.number += 1
        self.say({"type": "request", "id": self.number, "body": {"op": op, **fields}})
        while True:
            message = self.hear()
            if message["type"] == "response" and message["id"] == self.number:
                assert "Ok" in message["result"], (op, message["result"])
                return message["result"]["Ok"]

    def thread(self, thread):
        """All of one chat, as a window that opens now would get it."""
        self.number += 1
        number = self.number
        self.say({"type": "subscribe", "sub_id": number, "topic": {"kind": "thread", "id": thread}})
        while True:
            message = self.hear()
            if message["type"] == "snapshot" and message["sub_id"] == number:
                self.say({"type": "unsubscribe", "sub_id": number})
                return message["snapshot"]

    def close(self):
        self.pipe.close()


def start():
    keep = {"PATH", "SYSTEMROOT", "SYSTEMDRIVE", "TEMP", "TMP", "WINDIR", "COMSPEC", "PATHEXT", "USERNAME", "LANG", "TMPDIR"}
    env = {name: value for name, value in os.environ.items() if name.upper() in keep}
    person = os.path.join(SCRATCH, "person")
    os.makedirs(person, exist_ok=True)
    env.update(HOME=person, USERPROFILE=person, APPDATA=person, LOCALAPPDATA=person, AGENTLOFT_HOME=HOME, AGENTLOFT_FAKE_DEVICES="1")
    log = open(os.path.join(SCRATCH, "engine.log"), "ab")
    return psutil.Popen([PROGRAM, "--home", HOME, "run"], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=person)


def answers(snapshot):
    return [item["body"]["text"] for item in snapshot["items"] if item["body"]["kind"] == "assistant_message"]


def cost(engine, seconds):
    """What it and everything it started use: CPU time over that while, and memory at its end."""

    def look():
        family, used, waits = [engine, *engine.children(recursive=True)], 0.0, 0
        for one in family:
            times = one.cpu_times()
            used += times.user + times.system
            if hasattr(one, "num_ctx_switches"):
                try:
                    waits += one.num_ctx_switches().voluntary
                except (psutil.Error, NotImplementedError):
                    pass
        return family, used, waits

    _, used, waits = look()
    time.sleep(seconds)
    family, used_after, waits_after = look()
    memory = 0
    for one in family:
        info = one.memory_full_info()
        memory += getattr(info, "uss", info.rss)
    return {
        "seconds": seconds,
        "cpu_percent": round(100 * (used_after - used) / seconds, 3),
        "waits_per_second": round((waits_after - waits) / seconds, 1),
        "own_memory_mb": round(memory / 2**20, 1),
        "resident_mb": round(sum(one.memory_info().rss for one in family) / 2**20, 1),
        "programs": len(family),
        "threads": engine.num_threads(),
    }


def main():
    # A test that hangs ends here.
    alarm = threading.Timer(IDLE * 4 + 240, lambda: os._exit(3))
    alarm.daemon = True
    alarm.start()
    project = os.path.join(SCRATCH, "project")
    os.makedirs(project)
    began = time.monotonic()
    engine = start()
    line = Line()
    RESULT["start_seconds"] = round(time.monotonic() - began, 2)
    RESULT["idle_without_chats"] = cost(engine, 20)

    project_id = line.ask("add_project", path=project)["project"]["id"]
    chats = [line.ask("create_thread", project_id=project_id, harness="fake")["thread"]["id"] for _ in range(CHATS)]
    # Each works slowly, with three more messages waiting. Then the only window closes.
    for chat in chats:
        line.ask("send_message", thread_id=chat, text="first slow one two three four")
        for word in ["second", "third", "fourth"]:
            line.ask("enqueue", thread_id=chat, text=f"{word} waiting message")
    line.close()
    time.sleep(12)
    line = Line()
    want = ["echo: first slow one two three four"] + [f"echo: {word} waiting message" for word in ["second", "third", "fourth"]]
    said = [answers(line.thread(chat)) for chat in chats]
    RESULT["went_on_with_no_window"] = f"{sum(one == want for one in said)} of {CHATS}"
    if said[0] != want:
        RESULT["said"] = said[0]
    line.close()
    RESULT["idle_after_8_chats"] = cost(engine, IDLE)

    # A permission waits with nobody there, and is answered later by somebody else.
    line = Line()
    line.ask("send_message", thread_id=chats[0], text="please approve this")
    line.close()
    time.sleep(3)
    line = Line()
    snapshot = line.thread(chats[0])
    waiting = [one for one in snapshot.get("requests", []) if one.get("resolved_at") is None and one.get("decision") is None]
    RESULT["permission_waits"] = f"{len(waiting)}, chat is {snapshot['thread']['status']}"
    if waiting:
        line.ask("respond_request", thread_id=chats[0], request_id=waiting[-1]["id"], decision="allow_once")
        time.sleep(2)
        RESULT["permission_answered"] = answers(line.thread(chats[0]))[-1] == "echo: please approve this"

    # Killed in the middle of an answer with messages waiting.
    line.ask("send_message", thread_id=chats[1], text="slow " + "word " * 40)
    line.ask("enqueue", thread_id=chats[1], text="after the crash")
    time.sleep(1)
    engine.kill()
    engine.wait()
    line.close()
    engine = start()
    line = Line()
    time.sleep(3)
    snapshot = line.thread(chats[1])
    RESULT["after_a_kill"] = {
        "earlier_answers_kept": answers(snapshot)[:4] == want,
        "last_turn": snapshot["turns"][-1]["status"],
        "still_waiting": [one["text"] for one in snapshot["thread"].get("queue", snapshot.get("queue", []))],
        "status": snapshot["thread"]["status"],
    }
    # Its own way out.
    line.ask("shutdown", reason="user")
    engine.wait(timeout=30)
    RESULT["ends_cleanly"] = engine.returncode == 0
    print(json.dumps(RESULT, indent=2), flush=True)
    os._exit(0)


main()
