# Added for Aere Agents.
"""What a Mac's screen reader is told of the app's windows: asked of macOS the way VoiceOver asks, without its voice.

It can't say how VoiceOver reads it aloud, nor how its cursor goes through it.
"""

import time

import ApplicationServices as ax

# What a person can press or write in has to say what it is.
CONTROLS = {"AXButton", "AXCheckBox", "AXRadioButton", "AXMenuButton", "AXPopUpButton", "AXMenuItem", "AXLink", "AXTextField", "AXTextArea", "AXComboBox", "AXSlider", "AXDisclosureTriangle"}
# The Mac's own, which it names by itself.
OF_THE_MAC = {"AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"}
MOST = 5000


def may():
    """Whether this Mac lets us ask."""
    return bool(ax.AXIsProcessTrusted())


def _of(element, what):
    if element is None:
        return None
    error, value = ax.AXUIElementCopyAttributeValue(element, what, None)
    return value if error == 0 else None


def _words(element):
    for what in ("AXTitle", "AXDescription"):
        said = _of(element, what)
        if isinstance(said, str) and said.strip():
            return said.strip()
    return ""


def _windows(pid):
    app = ax.AXUIElementCreateApplication(pid)
    ax.AXUIElementSetMessagingTimeout(app, 5)
    return _of(app, "AXWindows") or []


def comes(pid):
    """The first question is what tells the app that a reader is there. What it is told comes with the next picture."""
    for window in _windows(pid):
        _of(window, "AXChildren")


def menu(pid, opened, press=None):
    """What the menu of the app's mark in the menu bar says, once `opened` has looked at it; then `press` is pressed in it, or it is closed."""
    app = ax.AXUIElementCreateApplication(pid)
    ax.AXUIElementSetMessagingTimeout(app, 5)
    (mark, *_) = _of(_of(app, "AXExtrasMenuBar"), "AXChildren") or [None]
    if mark is None:
        return None
    # (An open menu answers this only once it is closed.)
    ax.AXUIElementSetMessagingTimeout(mark, 1)
    ax.AXUIElementPerformAction(mark, "AXPress")
    time.sleep(1)
    opened()
    (list_, *_) = _of(mark, "AXChildren") or [None]
    rows = _of(list_, "AXChildren") if list_ else []
    said = [_words(mark), *(_words(row) for row in rows or [])]
    chosen = [row for row in rows or [] if _words(row) == press]
    if chosen:
        ax.AXUIElementPerformAction(chosen[0], "AXPress")
    elif list_:
        ax.AXUIElementPerformAction(list_, "AXCancel")
    time.sleep(1)
    return said


def tells(pid):
    """Its windows, a line for each thing in them, and what is wrong with them."""
    lines, wrong = [], []

    def goes(element, depth):
        if len(lines) >= MOST or depth > 60:
            return
        role = _of(element, "AXRole") or "?"
        words, value = _words(element), _of(element, "AXValue")
        error, actions = ax.AXUIElementCopyActionNames(element, None)
        actions = [] if error else [str(one) for one in actions]
        value = str(value)[:200] if isinstance(value, (str, int, float)) else ""
        about = _of(element, "AXHelp")
        lines.append("  " * depth + " | ".join(str(one) for one in (role, words[:200], value, about or "", ",".join(actions)) if one))
        if role in CONTROLS and _of(element, "AXSubrole") not in OF_THE_MAC:
            if not words:
                wrong.append(f"{role} without a name, value {value[:60]!r}")
            elif role == "AXButton" and "AXPress" not in actions and _of(element, "AXEnabled"):
                wrong.append(f"{role} {words[:60]!r} can't be pressed")
        for child in _of(element, "AXChildren") or []:
            goes(child, depth + 1)

    for window in _windows(pid):
        goes(window, 0)
    return lines, wrong
