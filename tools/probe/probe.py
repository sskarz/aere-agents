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
import traceback

import psutil

PROGRAM, SCRATCH = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
IDLE = int(sys.argv[3]) if len(sys.argv) > 3 else 60
CHATS = 8
WINDOWS = os.name == "nt"
HOME = os.path.join(SCRATCH, "home")
RESULT = {"system": sys.platform}
SEEN, WRONG = set(), []


def check(right, what, saw=None):
    if not right:
        WRONG.append(f"{what}: {saw}")


def finish(code):
    """Says what was seen whatever happened, and leaves nothing running."""
    for one in SEEN:
        try:
            one.kill()
        except psutil.Error:
            pass
    print(json.dumps({**RESULT, "wrong": WRONG}, indent=2), flush=True)
    os._exit(code)


def until(seconds, look):
    """What `look` says, as soon as it says something."""
    end = time.monotonic() + seconds
    while not (got := look()) and time.monotonic() < end:
        time.sleep(0.1)
    return got


def address():
    if not WINDOWS:
        near = os.path.join(HOME, "run", "agentloftd.sock")
        # `Paths::socket_file`; the engine is started without USER.
        return near if len(os.fsencode(near)) < 100 else f"/tmp/agentloft-user/{hashed(os.fsencode(HOME))}.sock"
    return rf"\\.\pipe\agentloftd-{hashed(HOME.lower().encode())}"


def hashed(name):
    number = 0xCBF29CE484222325
    for byte in name:
        number = ((number ^ byte) * 0x100000001B3) % 2**64
    return f"{number:016x}"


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
        with open(os.path.join(HOME, "private", "app.key"), encoding="ascii") as key:
            self.say({"type": "key", "key": key.read().strip()})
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
    engine = psutil.Popen([PROGRAM, "--home", HOME, "run"], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=person)
    SEEN.add(engine)
    return engine


def answers(snapshot):
    return [item["body"]["text"] for item in snapshot["items"] if item["body"]["kind"] == "assistant_message"]


def bodies(snapshot):
    return [item["body"] for item in snapshot["items"]]


def own(one):
    """Memory that is its alone and not a copy of a file: what the system can't take back."""
    if sys.platform == "linux":
        with open(f"/proc/{one.pid}/status") as file:
            return next(int(line.split()[1]) * 1024 for line in file if line.startswith("RssAnon"))
    if sys.platform == "darwin":
        import ctypes

        usage = (ctypes.c_uint64 * 20)()  # struct rusage_info_v2
        if ctypes.CDLL(None).proc_pid_rusage(one.pid, 2, usage):
            raise psutil.NoSuchProcess(one.pid)
        return usage[9]  # ri_phys_footprint, as Activity Monitor shows it
    return one.memory_info().private


def woken(one):
    """How often each of its threads (on a Mac: all of them together) went to sleep. Windows forgets the threads that ended."""
    if sys.platform == "win32":
        return {}
    if sys.platform != "linux":
        return {(one, 0): one.num_ctx_switches().voluntary}
    count = {}
    for task in os.listdir(f"/proc/{one.pid}/task"):
        try:
            with open(f"/proc/{one.pid}/task/{task}/status") as file:
                count[one, task] = next(int(line.split()[1]) for line in file if line.startswith("voluntary_ctxt"))
        except (FileNotFoundError, ProcessLookupError):
            pass
    return count


def cost(engine, seconds):
    """What it and everything it started use: CPU time over that while, and memory at its end."""
    first, last = {}, {}

    def look(start=False):
        family = []
        for one in [engine, *engine.children(recursive=True)]:
            try:
                times = one.cpu_times()
                now = {one: times.user + times.system, **woken(one)}
                size = own(one), one.memory_info().rss
            except (psutil.NoSuchProcess, FileNotFoundError, ProcessLookupError, StopIteration):
                if one is engine:
                    raise
                continue
            for what, count in now.items():
                first.setdefault(what, count if start else 0)
            last.update(now)
            SEEN.add(one)
            family.append(size)
        return family

    look(start=True)
    began = time.monotonic()
    # Every second: a program that comes and goes counts too.
    while (left := began + seconds - time.monotonic()) > 0:
        time.sleep(min(1, left))
        family = look()
    took = time.monotonic() - began
    used = sum(last[one] - first[one] for one in last if not isinstance(one, tuple))
    waits = sum(last[one] - first[one] for one in last if isinstance(one, tuple))
    return {
        "seconds": seconds,
        "cpu_percent": round(100 * used / took, 3),
        "waits_per_second": None if sys.platform == "win32" else round(waits / took, 1),
        "own_memory_mb": round(sum(size[0] for size in family) / 2**20, 1),
        "resident_mb": round(sum(size[1] for size in family) / 2**20, 1),
        "programs": len(family),
        "threads": engine.num_threads(),
    }


def main():
    # A test that hangs ends here.
    alarm = threading.Timer(IDLE * 4 + 240, lambda: (WRONG.append("it hung"), finish(3)))
    alarm.daemon = True
    alarm.start()
    project = os.path.join(SCRATCH, "project")
    os.makedirs(project)
    os.makedirs(HOME, exist_ok=True)
    os.makedirs(os.path.join(HOME, "private"))
    with open(os.path.join(HOME, "private", "config.toml"), "w") as file:
        file.write('[usage]\nprice_catalog = ""\n')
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
    left = time.time() * 1000
    line.close()
    time.sleep(20)
    back = time.time() * 1000
    line = Line()
    want = ["echo: first slow one two three four"] + [f"echo: {word} waiting message" for word in ["second", "third", "fourth"]]
    seen = [line.thread(chat) for chat in chats]
    said = [answers(one) for one in seen]
    for one in seen:
        turns = one["turns"]
        ends = [turn["ended_at_ms"] or float("inf") for turn in turns]
        waits = [after["started_at_ms"] - end for after, end in zip(turns[1:], ends)]
        check(answers(one) == want, "a chat didn't go on", answers(one))
        check(len(waits) == 3 and max(waits) < 3000 and left < ends[0] < 10000 + left and ends[-1] < back, "a chat went on late", waits)
    RESULT["went_on_with_no_window"] = f"{sum(one == want for one in said)} of {CHATS}"
    if said[0] != want:
        RESULT["said"] = said[0]
    line.close()
    RESULT["idle_after_8_chats"] = cost(engine, IDLE)

    # A permission waits with nobody there, and is answered later by somebody else.
    line = Line()
    line.ask("send_message", thread_id=chats[0], text="please approve this")
    line.close()
    time.sleep(5)
    back = time.time() * 1000
    line = Line()
    snapshot = line.thread(chats[0])
    waiting = [one for one in snapshot.get("requests", []) if one["status"] == "open"]
    RESULT["permission_waits"] = f"{len(waiting)}, chat is {snapshot['thread']['status']}"
    check(len(waiting) == 1 and snapshot["thread"]["status"] == "waiting_approval", "a permission doesn't wait", RESULT["permission_waits"])
    check(all(one["opened_at_ms"] < back for one in waiting), "a permission was only asked for when somebody looked")
    if waiting:
        line.ask("respond_request", thread_id=chats[0], request_id=waiting[-1]["id"], decision="allow_once")
        RESULT["permission_answered"] = until(10, lambda: answers(line.thread(chats[0]))[-1:] == ["echo: please approve this"])
        check(RESULT["permission_answered"], "the answer to a permission got lost")

    # Killed in the middle of an answer with messages waiting.
    long = "slow " + "word " * 40
    until(10, lambda: all(line.thread(chat)["thread"]["status"] == "idle" for chat in chats))
    before = [bodies(line.thread(chat)) for chat in chats]
    line.ask("send_message", thread_id=chats[1], text=long)
    line.ask("enqueue", thread_id=chats[1], text="after the crash")
    # It says a word every 0.4 s; what it said is on the disk 0.25 s later.
    until(10, lambda: answers(line.thread(chats[1]))[-1].startswith("echo: slow"))
    time.sleep(1)
    engine.kill()
    engine.wait()
    line.close()
    engine = start()
    line = Line()
    until(10, lambda: line.thread(chats[1])["thread"]["status"] == "idle")
    snapshot = line.thread(chats[1])
    RESULT["after_a_kill"] = {
        "earlier_answers_kept": answers(snapshot)[:4] == want,
        "last_turn": snapshot["turns"][-1]["status"],
        "still_waiting": [one["text"] for one in snapshot["thread"].get("queue", snapshot.get("queue", []))],
        "status": snapshot["thread"]["status"],
    }
    after = [bodies(line.thread(chat)) for chat in chats]
    check(all(new[: len(old)] == old for new, old in zip(after, before)), "a kill lost something said before")
    tail = after[1][len(before[1]) :]
    check([one["text"].strip() for one in tail if one["kind"] == "user_message"] == [long.strip()], "a kill lost the message being answered", tail)
    check(any(one["kind"] == "assistant_message" and one["text"].startswith("echo: slow") for one in tail), "a kill lost the answer so far", tail)
    # Still waiting a while later: only the person sends it on.
    time.sleep(3)
    check([one["text"] for one in line.thread(chats[1])["queue"]] == ["after the crash"], "the message that waited went off by itself")
    kill = RESULT["after_a_kill"]
    check((kill["last_turn"], kill["still_waiting"], kill["status"]) == ("interrupted", ["after the crash"], "idle"), "after a kill", kill)
    for one in snapshot["queue"]:
        line.ask("send_queued", thread_id=chats[1], id=one["id"])
    sent = until(10, lambda: answers(line.thread(chats[1]))[-1:] == ["echo: after the crash"])
    check(sent, "the message that waited over the kill can't be sent")
    # Its own way out.
    line.ask("shutdown", reason="user")
    engine.wait(timeout=60)
    RESULT["ends_cleanly"] = engine.returncode == 0
    check(RESULT["ends_cleanly"], "it ended with", engine.returncode)
    for name in ["idle_without_chats", "idle_after_8_chats"]:
        idle = RESULT[name]
        check(idle["cpu_percent"] < 2, f"{name} works", idle["cpu_percent"])
        check(idle["resident_mb"] < 150, f"{name} is big", idle["resident_mb"])


try:
    main()
except BaseException as problem:
    traceback.print_exc()
    WRONG.append(f"{type(problem).__name__}: {problem}")
finish(1 if WRONG else 0)
