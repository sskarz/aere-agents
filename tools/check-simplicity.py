#!/usr/bin/env python3
"""AI-Era Rust simplicity & strictness ratchet gate for aere-agents.

Scans non-test Rust source files under `crates/` using a lightweight Rust lexer
(handling `//` line comments, nested `/* ... */` block comments, normal `"..."`
and byte/C `"..."` strings, raw `r#"..."#` / `br#"..."#` / `cr#"..."#` strings,
raw identifiers like `r#match`, char literals `'/'` / `'"'` / `'\\''`, and
lifetimes) and strips `#[cfg(test)] mod ... { ... }` / `#[cfg(all(test, ...))]`
blocks before evaluating rules.

Rules (per-file ratchet, 0 new allowed):
  1. unwrap_prod          `.unwrap()` in non-test production code (all crates/)
  2. wildcard_arm         Catch-all `_ =>` match arms (crates/aere-*/)
  3. allow_no_reason      Bare `#[allow(...)]` / `#![allow(...)]` without a
                          reason comment or `reason = "..."` (all crates/)
  4. let_underscore_drop  `let _ =` silent value/error drop (crates/aere-*/)
  5. bool_soup            Structs with >3 stored `bool` fields (all crates/)
  6. json_value_domain    `serde_json::Value` in domain crates (crates/aere-*/)
  7. file_too_long        Non-test files over 800 non-test lines (all crates/)

Waivers (lexed comments only; NEVER matched inside string/char literals):
  // simplicity:allow <rule> — <reason>
  (Also accepts `--`, `–`, or `-` surrounded by whitespace; reason >= 3 chars.)
  For line-based rules, place on the same line or the immediately preceding line.
  For `file_too_long`, place within the first 20 lines of the file.

Usage:
  python3 tools/check-simplicity.py                  # check against budget JSON
  python3 tools/check-simplicity.py --update         # write baseline budget JSON
  python3 tools/check-simplicity.py --against=<ref>  # ratchet changed files vs git <ref>
  python3 tools/check-simplicity.py --self-test      # run built-in lexer & rule tests
"""

from __future__ import annotations

import argparse
import dataclasses
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Iterable

BUDGET_REL = Path("tools/simplicity-budget.json")
MAX_FILE_LINES = 800
WAIVER_HEADER_LINES = 20

RULES = (
    "unwrap_prod",
    "wildcard_arm",
    "allow_no_reason",
    "let_underscore_drop",
    "bool_soup",
    "json_value_domain",
    "file_too_long",
)

RULE_DESCRIPTIONS = {
    "unwrap_prod": ".unwrap() in non-test production code (crates/)",
    "wildcard_arm": "Catch-all `_ =>` match arm (crates/aere-*/)",
    "allow_no_reason": "Bare #[allow(...)] / #![allow(...)] without reason comment or reason = \"...\" (crates/)",
    "let_underscore_drop": "`let _ =` silent error/value drop (crates/aere-*/)",
    "bool_soup": "Struct with >3 stored `bool` fields (crates/)",
    "json_value_domain": "`serde_json::Value` in crates/aere-*/",
    "file_too_long": f"Non-test file over {MAX_FILE_LINES} non-test lines (crates/)",
}

AERE_ONLY_RULES = frozenset({"wildcard_arm", "let_underscore_drop", "json_value_domain"})

WAIVER_RE = re.compile(
    r"simplicity:allow\s+([a-z_]+)\s+(?:—|–|--|-)\s*(\S.{2,})"
)

REASON_WORD_RE = re.compile(r"[A-Za-z]{2,}")

# Regex accelerator for the Rust lexer. Multi-char punctuation precedes single-char.
TOKEN_RE = re.compile(
    r"//|/\*|"
    r"(?:br|cr|r)(?=#*\"|#[A-Za-z_])|"
    r"(?:b|c)?\"|"
    r"b?'|"
    r"[A-Za-z_][A-Za-z0-9_]*|"
    r"=>|::|->|\.\.|"
    r"[{}()\[\];.,:=>!#?<>&|+\-*/%^@~]|"
    r"\n"
)


@dataclasses.dataclass(frozen=True, slots=True)
class Token:
    kind: str  # IDENT, PUNCT, STR, CHAR
    text: str
    line: int
    end_line: int


@dataclasses.dataclass(frozen=True, slots=True)
class Comment:
    line: int
    end_line: int
    text: str
    is_doc: bool


@dataclasses.dataclass(frozen=True, slots=True)
class Violation:
    rule: str
    line: int
    detail: str


@dataclasses.dataclass(frozen=True, slots=True)
class LexResult:
    tokens: list[Token]
    comments: list[Comment]


def _scan_block_comment(source: str, start: int, line: int) -> tuple[int, int, str]:
    """Scan a nested Rust block comment starting at `/*`."""
    n = len(source)
    i = start + 2
    depth = 1
    while i < n and depth > 0:
        nxt_open = source.find("/*", i)
        nxt_close = source.find("*/", i)
        if nxt_close == -1:
            chunk = source[start:]
            return n, line + chunk.count("\n"), source[start + 2 :]
        if nxt_open != -1 and nxt_open < nxt_close:
            depth += 1
            i = nxt_open + 2
        else:
            depth -= 1
            i = nxt_close + 2
    raw = source[start:i]
    end_line = line + raw.count("\n")
    inner = raw[2:-2] if raw.endswith("*/") and len(raw) >= 4 else raw[2:]
    return i, end_line, inner


def _scan_raw_string(source: str, start: int, prefix_len: int, line: int) -> tuple[int, int] | None:
    """Scan `r#*"..."#*`, `br#*"..."#*`, or `cr#*"..."#*`.

    Returns None when the input is actually a raw identifier like `r#match`.
    """
    n = len(source)
    i = start + prefix_len
    hashes = 0
    while i < n and source[i] == "#":
        hashes += 1
        i += 1
    if i >= n or source[i] != '"':
        return None
    closing = '"' + ("#" * hashes)
    end = source.find(closing, i + 1)
    if end == -1:
        end_pos = n
    else:
        end_pos = end + len(closing)
    return end_pos, line + source.count("\n", start, end_pos)


def _scan_normal_string(source: str, start: int, quote_pos: int, line: int) -> tuple[int, int]:
    """Scan `"..."`, `b"..."`, or `c"..."` handling backslash escapes."""
    n = len(source)
    i = quote_pos + 1
    while i < n:
        bs = source.find("\\", i)
        q = source.find('"', i)
        if q == -1:
            return n, line + source.count("\n", start, n)
        if bs != -1 and bs < q:
            i = bs + 2
            continue
        return q + 1, line + source.count("\n", start, q + 1)
    return n, line + source.count("\n", start, n)


def _scan_char_literal(source: str, start: int, quote_pos: int, is_byte: bool, line: int) -> tuple[int, int] | None:
    """Scan `'a'`, `'/'`, `'"'`, `'\\''`, `'\\u{...}'`, `b'x'`.

    Returns None for lifetimes like `'a` or `'static`.
    """
    n = len(source)
    i = quote_pos + 1
    if i >= n:
        return None
    ch = source[i]
    if ch == "\\":
        # Escaped char literal: find closing quote before newline.
        j = i + 1
        if j >= n:
            return None
        if source[j] == "u" and j + 1 < n and source[j + 1] == "{":
            close_brace = source.find("}", j + 2)
            if close_brace != -1 and close_brace + 1 < n and source[close_brace + 1] == "'":
                end_pos = close_brace + 2
                return end_pos, line + source.count("\n", start, end_pos)
            return None
        if source[j] == "x":
            if j + 3 < n and source[j + 3] == "'":
                end_pos = j + 4
                return end_pos, line + source.count("\n", start, end_pos)
            return None
        if j + 1 < n and source[j + 1] == "'":
            end_pos = j + 2
            return end_pos, line + source.count("\n", start, end_pos)
        return None
    if ch == "'" or ch == "\n":
        return None
    if i + 1 < n and source[i + 1] == "'":
        end_pos = i + 2
        return end_pos, line
    if is_byte:
        return None
    return None


def lex_rust(source: str) -> LexResult:
    """Lex Rust source into code tokens and comment records with 1-based lines."""
    tokens: list[Token] = []
    comments: list[Comment] = []
    n = len(source)
    pos = 0
    line = 1
    search = TOKEN_RE.search

    while pos < n:
        m = search(source, pos)
        if m is None:
            break
        start = m.start()
        end = m.end()
        # Count newlines skipped between previous pos and this token start.
        if start > pos:
            line += source.count("\n", pos, start)
        tok = m.group(0)

        if tok == "\n":
            line += 1
            pos = end
            continue

        if tok == "//":
            nl = source.find("\n", end)
            if nl == -1:
                text = source[end:]
                pos = n
            else:
                text = source[end:nl]
                pos = nl
            is_doc = text.startswith("/") and not text.startswith("//") or text.startswith("!")
            comments.append(Comment(line=line, end_line=line, text=text, is_doc=is_doc))
            continue

        if tok == "/*":
            new_pos, end_line, inner = _scan_block_comment(source, start, line)
            is_doc = (inner.startswith("*") and not inner.startswith("*/") and not inner.startswith("**")) or inner.startswith("!")
            comments.append(Comment(line=line, end_line=end_line, text=inner, is_doc=is_doc))
            line = end_line
            pos = new_pos
            continue

        if tok in ("r", "br", "cr"):
            # Must not be immediately preceded by an identifier character.
            if start == 0 or not (source[start - 1].isalnum() or source[start - 1] == "_"):
                raw = _scan_raw_string(source, start, len(tok), line)
                if raw is not None:
                    new_pos, end_line = raw
                    tokens.append(Token(kind="STR", text="", line=line, end_line=end_line))
                    line = end_line
                    pos = new_pos
                    continue
                # Raw identifier: r#ident (keep `ident` as IDENT)
                if end < n and source[end] == "#" and end + 1 < n and (source[end + 1].isalpha() or source[end + 1] == "_"):
                    id_end = end + 1
                    while id_end < n and (source[id_end].isalnum() or source[id_end] == "_"):
                        id_end += 1
                    ident_text = source[end + 1 : id_end]
                    tokens.append(Token(kind="IDENT", text=ident_text, line=line, end_line=line))
                    pos = id_end
                    continue
            tokens.append(Token(kind="IDENT", text=tok, line=line, end_line=line))
            pos = end
            continue

        if tok in ('"', 'b"', 'c"'):
            if tok != '"' and start > 0 and (source[start - 1].isalnum() or source[start - 1] == "_"):
                # Trailing `b` or `c` of an identifier? (Regex normally captures full ident.)
                tokens.append(Token(kind="IDENT", text=tok[:-1], line=line, end_line=line))
                pos = end - 1
                continue
            new_pos, end_line = _scan_normal_string(source, start, end - 1, line)
            tokens.append(Token(kind="STR", text="", line=line, end_line=end_line))
            line = end_line
            pos = new_pos
            continue

        if tok in ("'", "b'"):
            is_byte = tok == "b'"
            if is_byte and start > 0 and (source[start - 1].isalnum() or source[start - 1] == "_"):
                tokens.append(Token(kind="IDENT", text="b", line=line, end_line=line))
                pos = end - 1
                continue
            ch_res = _scan_char_literal(source, start, end - 1, is_byte, line)
            if ch_res is not None:
                new_pos, end_line = ch_res
                tokens.append(Token(kind="CHAR", text="", line=line, end_line=end_line))
                line = end_line
                pos = new_pos
                continue
            if is_byte:
                tokens.append(Token(kind="IDENT", text="b", line=line, end_line=line))
                pos = end - 1
            else:
                tokens.append(Token(kind="PUNCT", text="'", line=line, end_line=line))
                pos = end
            continue

        c0 = tok[0]
        if c0.isalpha() or c0 == "_":
            tokens.append(Token(kind="IDENT", text=tok, line=line, end_line=line))
        else:
            tokens.append(Token(kind="PUNCT", text=tok, line=line, end_line=line))
        pos = end

    return LexResult(tokens=tokens, comments=comments)


def _match_delim(tokens: list[Token], open_idx: int, open_ch: str, close_ch: str) -> int | None:
    """Return index of matching closing delimiter token, or None."""
    depth = 0
    for i in range(open_idx, len(tokens)):
        t = tokens[i]
        if t.kind == "PUNCT":
            if t.text == open_ch:
                depth += 1
            elif t.text == close_ch:
                depth -= 1
                if depth == 0:
                    return i
    return None


def _is_cfg_test_expr(tokens: list[Token]) -> bool:
    """Return True if token list inside `cfg(...)` is `test` or `all(test, ...)`."""
    if not tokens:
        return False
    if len(tokens) == 1 and tokens[0].kind == "IDENT" and tokens[0].text == "test":
        return True
    if len(tokens) >= 3 and tokens[0].kind == "IDENT" and tokens[0].text == "all" and tokens[1].kind == "PUNCT" and tokens[1].text == "(":
        close = _match_delim(tokens, 1, "(", ")")
        if close is None or close != len(tokens) - 1:
            return False
        # Check top-level comma-separated args inside all(...).
        inner = tokens[2:close]
        depth = 0
        arg: list[Token] = []
        for t in inner:
            if t.kind == "PUNCT" and t.text in ("(", "[", "{"):
                depth += 1
                arg.append(t)
            elif t.kind == "PUNCT" and t.text in (")", "]", "}"):
                depth -= 1
                arg.append(t)
            elif t.kind == "PUNCT" and t.text == "," and depth == 0:
                if _is_cfg_test_expr(arg):
                    return True
                arg = []
            else:
                arg.append(t)
        if _is_cfg_test_expr(arg):
            return True
    return False


def _scan_item_header(
    tokens: list[Token], start_idx: int, semi_only: bool = False
) -> tuple[int | None, str | None]:
    """Scan an item header from `start_idx` until top-level `{` or `;`.

    Jumps over balanced `(...)`, `[...]`, and any `{...}` nested inside
    generic/where angle brackets (`where T: Trait<{1}>`, `Fn() -> bool`,
    `Trait<{ 1 < 2 }>`). Returns `(index, kind)` where kind is `'{'`, `';'`, or None.
    """
    n = len(tokens)
    k = start_idx
    angle_depth = 0
    while k < n:
        tk = tokens[k]
        if tk.kind == "PUNCT":
            txt = tk.text
            if txt == "(":
                close = _match_delim(tokens, k, "(", ")")
                if close is None:
                    return None, None
                k = close + 1
                continue
            if txt == "[":
                close = _match_delim(tokens, k, "[", "]")
                if close is None:
                    return None, None
                k = close + 1
                continue
            if txt == "{":
                if semi_only or angle_depth > 0:
                    close = _match_delim(tokens, k, "{", "}")
                    if close is None:
                        return None, None
                    k = close + 1
                    continue
                return k, "{"
            if txt == ";":
                if semi_only or angle_depth == 0:
                    return k, ";"
            elif not semi_only:
                if txt == "<":
                    angle_depth += 1
                elif txt == ">":
                    angle_depth = max(0, angle_depth - 1)
        k += 1
    return None, None


def _skip_angle_group(tokens: list[Token], open_idx: int) -> int | None:
    """Return index right after the matching `>` of a generic `<...>` list."""
    n = len(tokens)
    k = open_idx + 1
    angle_depth = 1
    while k < n and angle_depth > 0:
        tk = tokens[k]
        if tk.kind == "PUNCT":
            txt = tk.text
            if txt in ("(", "[", "{"):
                close = _match_delim(tokens, k, txt, {"(": ")", "[": "]", "{": "}"}[txt])
                if close is None:
                    return None
                k = close + 1
                continue
            if txt == "<":
                angle_depth += 1
            elif txt == ">":
                angle_depth -= 1
                if angle_depth == 0:
                    return k + 1
        k += 1
    return None


def _strip_cfg_test_items(tokens: list[Token]) -> tuple[list[Token], set[int]]:
    """Remove `#[cfg(test)]` / `#[cfg(all(test, ...))]` items from tokens.

    Consumes the entire contiguous outer attribute group (`#[allow(...)]` before
    or after `#[cfg(test)]`) and handles `mod { ... }`, `fn`, `impl`, `struct`,
    `enum`, `trait`, `const`, `static`, `type`, and `use` items (including
    declaration-only `mod tests;` and `where T: Trait<{1}>` headers).
    Returns (filtered_tokens, excluded_lines).
    """
    item_keywords = frozenset({"mod", "fn", "impl", "struct", "enum", "trait", "const", "static", "type", "use"})
    modifier_keywords = frozenset({"pub", "async", "unsafe", "extern", "default"})
    n = len(tokens)
    keep: list[Token] = []
    excluded_lines: set[int] = set()
    i = 0

    while i < n:
        # Gather a contiguous group of outer attributes `#[...]`.
        if tokens[i].kind == "PUNCT" and tokens[i].text == "#" and i + 1 < n and tokens[i + 1].kind == "PUNCT" and tokens[i + 1].text == "[":
            group_start = i
            j = i
            has_cfg_test = False
            while j < n and tokens[j].kind == "PUNCT" and tokens[j].text == "#" and j + 1 < n and tokens[j + 1].kind == "PUNCT" and tokens[j + 1].text == "[":
                attr_end = _match_delim(tokens, j + 1, "[", "]")
                if attr_end is None:
                    break
                attr_body = tokens[j + 2 : attr_end]
                if (
                    len(attr_body) >= 3
                    and attr_body[0].kind == "IDENT"
                    and attr_body[0].text == "cfg"
                    and attr_body[1].kind == "PUNCT"
                    and attr_body[1].text == "("
                    and _match_delim(attr_body, 1, "(", ")") == len(attr_body) - 1
                    and _is_cfg_test_expr(attr_body[2:-1])
                ):
                    has_cfg_test = True
                j = attr_end + 1

            group_end = j
            if has_cfg_test:
                # Skip visibility/item modifiers (`pub(crate)`, `async`, `unsafe`, etc.).
                while j < n and tokens[j].kind == "IDENT" and tokens[j].text in modifier_keywords:
                    kw = tokens[j].text
                    j += 1
                    if kw == "pub" and j < n and tokens[j].kind == "PUNCT" and tokens[j].text == "(":
                        vis_end = _match_delim(tokens, j, "(", ")")
                        if vis_end is not None:
                            j = vis_end + 1
                    elif kw == "extern" and j < n and tokens[j].kind == "STR":
                        j += 1
                # `const fn` / `const unsafe fn`
                if j + 1 < n and tokens[j].kind == "IDENT" and tokens[j].text == "const" and tokens[j + 1].kind == "IDENT" and tokens[j + 1].text in ("fn", "unsafe"):
                    j += 1
                    if j < n and tokens[j].kind == "IDENT" and tokens[j].text == "unsafe":
                        j += 1
                if j < n and tokens[j].kind == "IDENT" and tokens[j].text in item_keywords:
                    item_kw = tokens[j].text
                    semi_only = item_kw in ("use", "const", "static")
                    hdr_idx, hdr_kind = _scan_item_header(tokens, j + 1, semi_only=semi_only)
                    if hdr_kind == ";":
                        assert hdr_idx is not None
                        excluded_lines.update(range(tokens[group_start].line, tokens[hdr_idx].end_line + 1))
                        i = hdr_idx + 1
                        continue
                    if hdr_kind == "{":
                        assert hdr_idx is not None
                        close_idx = _match_delim(tokens, hdr_idx, "{", "}")
                        if close_idx is not None:
                            excluded_lines.update(range(tokens[group_start].line, tokens[close_idx].end_line + 1))
                            i = close_idx + 1
                            continue

            keep.extend(tokens[group_start:group_end])
            i = group_end
            continue

        keep.append(tokens[i])
        i += 1

    return keep, excluded_lines


def _extract_waivers(comments: list[Comment]) -> dict[str, set[int]]:
    """Extract `simplicity:allow <rule> — <reason>` waivers from lexed comments."""
    waivers: dict[str, set[int]] = {}
    for c in comments:
        for m in WAIVER_RE.finditer(c.text):
            rule = m.group(1)
            if rule in RULES:
                lines = waivers.setdefault(rule, set())
                lines.add(c.line)
                if c.end_line != c.line:
                    lines.add(c.end_line)
    return waivers


def _is_waived(waivers: dict[str, set[int]], rule: str, line: int) -> bool:
    lines = waivers.get(rule)
    if not lines:
        return False
    return line in lines or (line - 1) in lines


def _is_waived_file(waivers: dict[str, set[int]], rule: str) -> bool:
    lines = waivers.get(rule)
    if not lines:
        return False
    return any(ln <= WAIVER_HEADER_LINES for ln in lines)


def _has_reason_comment(comments_by_line: dict[int, list[Comment]], attr_line: int) -> bool:
    """Return True if a non-doc comment with words is on the same line or directly above."""
    for c in comments_by_line.get(attr_line, ()):
        if not c.is_doc and REASON_WORD_RE.search(c.text):
            return True
    cur = attr_line - 1
    while cur >= 1:
        line_comments = comments_by_line.get(cur)
        if not line_comments:
            break
        if any(not c.is_doc and REASON_WORD_RE.search(c.text) for c in line_comments):
            return True
        if all(c.is_doc for c in line_comments):
            break
        cur -= 1
    return False


def _attr_has_reason_arg(attr_tokens: list[Token]) -> bool:
    """Return True if `#[allow(..., reason = "...")]` includes a `reason` literal."""
    for i in range(len(attr_tokens) - 2):
        if (
            attr_tokens[i].kind == "IDENT"
            and attr_tokens[i].text == "reason"
            and attr_tokens[i + 1].kind == "PUNCT"
            and attr_tokens[i + 1].text == "="
            and attr_tokens[i + 2].kind == "STR"
        ):
            return True
    return False


def _count_struct_bool_fields(body_tokens: list[Token], named: bool = True) -> int:
    """Count top-level stored `bool` fields in a named `{ ... }` or tuple `( ... )` struct body."""
    bools = 0
    depth_angle = 0
    field: list[Token] = []

    def check_field(toks: list[Token]) -> bool:
        if not toks:
            return False
        # Skip leading attributes `#[...]`
        idx = 0
        while idx < len(toks) and toks[idx].kind == "PUNCT" and toks[idx].text == "#" and idx + 1 < len(toks) and toks[idx + 1].kind == "PUNCT" and toks[idx + 1].text == "[":
            end = _match_delim(toks, idx + 1, "[", "]")
            if end is None:
                return False
            idx = end + 1
        if not named:
            # Skip optional field visibility (`pub`, `pub(crate)`, etc.).
            if idx < len(toks) and toks[idx].kind == "IDENT" and toks[idx].text == "pub":
                idx += 1
                if idx < len(toks) and toks[idx].kind == "PUNCT" and toks[idx].text == "(":
                    end = _match_delim(toks, idx, "(", ")")
                    if end is None:
                        return False
                    idx = end + 1
            ty = toks[idx:]
            return len(ty) == 1 and ty[0].kind == "IDENT" and ty[0].text == "bool"
        # Named field: find top-level `:` separating field name from type.
        colon_idx = None
        k = idx
        while k < len(toks):
            t = toks[k]
            if t.kind == "PUNCT":
                if t.text in ("(", "[", "{"):
                    close = _match_delim(toks, k, t.text, {"(": ")", "[": "]", "{": "}"}[t.text])
                    if close is None:
                        return False
                    k = close + 1
                    continue
                if t.text == ":":
                    colon_idx = k
                    break
            k += 1
        if colon_idx is None:
            return False
        ty = toks[colon_idx + 1 :]
        return len(ty) == 1 and ty[0].kind == "IDENT" and ty[0].text == "bool"

    k = 0
    nb = len(body_tokens)
    while k < nb:
        t = body_tokens[k]
        if t.kind == "PUNCT":
            txt = t.text
            if txt in ("(", "[", "{"):
                close = _match_delim(body_tokens, k, txt, {"(": ")", "[": "]", "{": "}"}[txt])
                if close is None:
                    field.extend(body_tokens[k:])
                    break
                field.extend(body_tokens[k : close + 1])
                k = close + 1
                continue
            if txt == "<":
                depth_angle += 1
            elif txt == ">":
                depth_angle = max(0, depth_angle - 1)
            elif txt == "," and depth_angle == 0:
                if check_field(field):
                    bools += 1
                field = []
                k += 1
                continue
        field.append(t)
        k += 1

    if field and check_field(field):
        bools += 1
    return bools


def is_test_path(rel_path: str) -> bool:
    """Return True if path is a test file that should be skipped."""
    norm = rel_path.replace("\\", "/")
    parts = norm.split("/")
    for seg in parts[:-1]:
        if seg == "tests" or seg.endswith("_tests"):
            return True
    name = parts[-1]
    return name.endswith("tests.rs")


def scan_source(rel_path: str, source: str) -> list[Violation]:
    """Scan a single Rust source string and return all unwaived violations."""
    if is_test_path(rel_path):
        return []

    norm_path = rel_path.replace("\\", "/")
    in_aere = norm_path.startswith("crates/aere-")
    lexed = lex_rust(source)
    tokens, excluded_lines = _strip_cfg_test_items(lexed.tokens)
    prod_comments = [
        c
        for c in lexed.comments
        if c.line not in excluded_lines and c.end_line not in excluded_lines
    ]
    waivers = _extract_waivers(prod_comments)

    comments_by_line: dict[int, list[Comment]] = {}
    for c in prod_comments:
        for ln in range(c.line, c.end_line + 1):
            comments_by_line.setdefault(ln, []).append(c)

    violations: list[Violation] = []
    n = len(tokens)

    # Non-test line count for `file_too_long`.
    total_lines = len(source.splitlines())
    non_test_lines = total_lines - len(excluded_lines)
    if non_test_lines > MAX_FILE_LINES and not _is_waived_file(waivers, "file_too_long"):
        violations.append(
            Violation(
                rule="file_too_long",
                line=1,
                detail=f"{non_test_lines} non-test lines (max {MAX_FILE_LINES})",
            )
        )

    i = 0
    while i < n:
        t = tokens[i]

        # 1. unwrap_prod: `.unwrap()` or `.unwrap::<...>(...)`
        if (
            t.kind == "PUNCT"
            and t.text == "."
            and i + 2 < n
            and tokens[i + 1].kind == "IDENT"
            and tokens[i + 1].text == "unwrap"
        ):
            nxt = tokens[i + 2]
            is_call = nxt.kind == "PUNCT" and nxt.text == "("
            if not is_call and nxt.kind == "PUNCT" and nxt.text == "::" and i + 3 < n and tokens[i + 3].kind == "PUNCT" and tokens[i + 3].text == "<":
                is_call = True
            if is_call and not _is_waived(waivers, "unwrap_prod", tokens[i + 1].line):
                violations.append(Violation("unwrap_prod", tokens[i + 1].line, ".unwrap()"))

        # 2. wildcard_arm: `_ =>` in crates/aere-*/
        if (
            in_aere
            and t.kind == "IDENT"
            and t.text == "_"
            and i + 1 < n
            and tokens[i + 1].kind == "PUNCT"
            and tokens[i + 1].text == "=>"
            and not _is_waived(waivers, "wildcard_arm", t.line)
        ):
            violations.append(Violation("wildcard_arm", t.line, "_ =>"))

        # 3. allow_no_reason: #[allow(...)] or #![allow(...)]
        if t.kind == "PUNCT" and t.text == "#":
            bracket_idx = i + 1
            if bracket_idx < n and tokens[bracket_idx].kind == "PUNCT" and tokens[bracket_idx].text == "!":
                bracket_idx += 1
            if bracket_idx < n and tokens[bracket_idx].kind == "PUNCT" and tokens[bracket_idx].text == "[":
                attr_end = _match_delim(tokens, bracket_idx, "[", "]")
                if attr_end is not None:
                    inner = tokens[bracket_idx + 1 : attr_end]
                    if (
                        len(inner) >= 3
                        and inner[0].kind == "IDENT"
                        and inner[0].text == "allow"
                        and inner[1].kind == "PUNCT"
                        and inner[1].text == "("
                        and not _attr_has_reason_arg(inner)
                        and not _has_reason_comment(comments_by_line, t.line)
                        and not _is_waived(waivers, "allow_no_reason", t.line)
                    ):
                        violations.append(Violation("allow_no_reason", t.line, "#[allow(...)] without reason"))

        # 4. let_underscore_drop: `let _ =` in crates/aere-*/
        if (
            in_aere
            and t.kind == "IDENT"
            and t.text == "let"
            and i + 2 < n
            and tokens[i + 1].kind == "IDENT"
            and tokens[i + 1].text == "_"
            and tokens[i + 2].kind == "PUNCT"
            and tokens[i + 2].text == "="
            and not _is_waived(waivers, "let_underscore_drop", t.line)
        ):
            violations.append(Violation("let_underscore_drop", t.line, "let _ ="))

        # 5. bool_soup: named `struct Name ... { ... }` or tuple `struct Name(...);` with >3 stored `bool` fields
        if t.kind == "IDENT" and t.text == "struct" and i + 2 < n and tokens[i + 1].kind == "IDENT":
            name = tokens[i + 1].text
            j = i + 2
            if tokens[j].kind == "PUNCT" and tokens[j].text == "<":
                after_generics = _skip_angle_group(tokens, j)
                j = after_generics if after_generics is not None else n
            if j < n and tokens[j].kind == "PUNCT" and tokens[j].text == "(":
                close = _match_delim(tokens, j, "(", ")")
                if close is not None:
                    bool_count = _count_struct_bool_fields(tokens[j + 1 : close], named=False)
                    if bool_count > 3 and not _is_waived(waivers, "bool_soup", t.line):
                        violations.append(
                            Violation("bool_soup", t.line, f"struct {name} has {bool_count} bool fields")
                        )
            elif j < n:
                hdr_idx, hdr_kind = _scan_item_header(tokens, j)
                if hdr_kind == "{":
                    assert hdr_idx is not None
                    close = _match_delim(tokens, hdr_idx, "{", "}")
                    if close is not None:
                        bool_count = _count_struct_bool_fields(tokens[hdr_idx + 1 : close], named=True)
                        if bool_count > 3 and not _is_waived(waivers, "bool_soup", t.line):
                            violations.append(
                                Violation("bool_soup", t.line, f"struct {name} has {bool_count} bool fields")
                            )

        # 6. json_value_domain: `serde_json::Value` in crates/aere-*/
        if (
            in_aere
            and t.kind == "IDENT"
            and t.text == "serde_json"
            and i + 2 < n
            and tokens[i + 1].kind == "PUNCT"
            and tokens[i + 1].text == "::"
            and tokens[i + 2].kind == "IDENT"
            and tokens[i + 2].text == "Value"
            and not _is_waived(waivers, "json_value_domain", t.line)
        ):
            violations.append(Violation("json_value_domain", t.line, "serde_json::Value"))

        i += 1

    return violations


def collect_rs_files(root: Path) -> list[Path]:
    """Return sorted list of non-test `.rs` files under `root/crates`."""
    crates = root / "crates"
    if not crates.is_dir():
        return []
    result: list[Path] = []
    for base, dirs, files in os.walk(crates):
        dirs.sort()
        # Skip target/ if ever nested under crates/
        if "target" in dirs:
            dirs.remove("target")
        for fname in sorted(files):
            if not fname.endswith(".rs"):
                continue
            full = Path(base) / fname
            rel = full.relative_to(root).as_posix()
            if not is_test_path(rel):
                result.append(full)
    return result


def scan_repo(root: Path) -> tuple[dict[str, dict[str, int]], list[tuple[str, Violation]]]:
    """Scan all non-test `.rs` files in `root`.

    Returns:
      counts: {rule: {rel_path: count}} (only entries with count > 0)
      all_violations: [(rel_path, Violation), ...]
    """
    counts: dict[str, dict[str, int]] = {rule: {} for rule in RULES}
    all_violations: list[tuple[str, Violation]] = []
    for full in collect_rs_files(root):
        rel = full.relative_to(root).as_posix()
        source = full.read_text(encoding="utf-8", errors="replace")
        viols = scan_source(rel, source)
        for v in viols:
            all_violations.append((rel, v))
            rule_map = counts[v.rule]
            rule_map[rel] = rule_map.get(rel, 0) + 1
    return counts, all_violations


def build_budget(counts: dict[str, dict[str, int]]) -> dict:
    """Serialize counts into the deterministic budget JSON structure."""
    rules_obj: dict[str, dict] = {}
    for rule in RULES:
        rule_counts = counts.get(rule, {})
        files = {k: rule_counts[k] for k in sorted(rule_counts)}
        rules_obj[rule] = {
            "total": sum(files.values()),
            "files": files,
        }
    return {
        "version": 1,
        "max_file_lines": MAX_FILE_LINES,
        "rules": rules_obj,
    }


def check_against_budget(
    counts: dict[str, dict[str, int]],
    budget: dict,
    all_violations: list[tuple[str, Violation]],
) -> tuple[list[str], int]:
    """Compare scanned counts against budget JSON. Returns (errors, improvements)."""
    errors: list[str] = []
    improvements = 0
    budget_rules = budget.get("rules", {})

    viols_by_key: dict[tuple[str, str], list[Violation]] = {}
    for rel, v in all_violations:
        viols_by_key.setdefault((v.rule, rel), []).append(v)

    for rule in RULES:
        cur_files = counts.get(rule, {})
        bud_files = budget_rules.get(rule, {}).get("files", {})
        all_paths = sorted(set(cur_files) | set(bud_files))
        for path in all_paths:
            cur = cur_files.get(path, 0)
            bud = bud_files.get(path, 0)
            if cur > bud:
                lines = ", ".join(
                    f"L{v.line}: {v.detail}" for v in viols_by_key.get((rule, path), ())[:5]
                )
                suffix = f" ({lines})" if lines else ""
                errors.append(
                    f"[{rule}] {path}: {cur} > budget {bud} (+{cur - bud}){suffix}"
                )
            elif cur < bud:
                improvements += bud - cur

    return errors, improvements


def _git_stdout(root: Path, args: list[str]) -> str | None:
    proc = subprocess.run(
        ["git", *args],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return None
    return proc.stdout


def _git_ref_exists(root: Path, ref: str) -> bool:
    proc = subprocess.run(
        ["git", "rev-parse", "--verify", f"{ref}^{{commit}}"],
        cwd=root,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    return proc.returncode == 0


def check_against_ref(root: Path, ref: str) -> tuple[int, list[str]]:
    """Ratchet all changed non-test `.rs` files under `crates/` against git `ref`."""
    if not _git_ref_exists(root, ref):
        return 2, [f"error: git ref not found: {ref}"]

    diff_out = _git_stdout(
        root, ["diff", "--name-only", "--diff-filter=ACMRT", "-z", ref, "--", "crates/"]
    )
    if diff_out is None:
        return 2, [f"error: git diff against {ref} failed"]

    untracked_out = _git_stdout(
        root, ["ls-files", "--others", "--exclude-standard", "-z", "--", "crates/"]
    )
    if untracked_out is None:
        return 2, ["error: git ls-files failed"]

    changed = sorted(
        {
            p
            for p in (diff_out.split("\0") + untracked_out.split("\0"))
            if p.endswith(".rs") and not is_test_path(p)
        }
    )
    if not changed:
        return 0, []

    errors: list[str] = []
    for rel in changed:
        full = root / rel
        if not full.is_file():
            continue
        cur_src = full.read_text(encoding="utf-8", errors="replace")
        cur_viols = scan_source(rel, cur_src)
        cur_counts: dict[str, int] = {}
        viols_by_rule: dict[str, list[Violation]] = {}
        for v in cur_viols:
            cur_counts[v.rule] = cur_counts.get(v.rule, 0) + 1
            viols_by_rule.setdefault(v.rule, []).append(v)

        base_src = _git_stdout(root, ["show", f"{ref}:{rel}"])
        base_counts: dict[str, int] = {}
        if base_src is not None:
            for v in scan_source(rel, base_src):
                base_counts[v.rule] = base_counts.get(v.rule, 0) + 1

        for rule in RULES:
            cur = cur_counts.get(rule, 0)
            base = base_counts.get(rule, 0)
            if cur > base:
                lines = ", ".join(
                    f"L{v.line}: {v.detail}" for v in viols_by_rule.get(rule, ())[:5]
                )
                errors.append(
                    f"[{rule}] {rel}: {cur} > {ref} ({base}) (+{cur - base}) ({lines})"
                )

    return (1 if errors else 0), errors


def _format_summary(counts: dict[str, dict[str, int]]) -> str:
    lines = ["Simplicity scan summary:"]
    for rule in RULES:
        files = counts.get(rule, {})
        lines.append(f"  {rule:<22} {sum(files.values()):5d} in {len(files):4d} files")
    return "\n".join(lines)


def run_self_test() -> int:
    """Comprehensive self-test for Rust lexer, exclusions, rules, waivers, and ratchet."""

    def counts_for(path: str, src: str) -> dict[str, int]:
        out: dict[str, int] = {}
        for v in scan_source(path, src):
            out[v.rule] = out.get(v.rule, 0) + 1
        return out

    # 1. Raw strings (r"...", r#"..."#, r##"..."##, br#"..."#, cr#"..."#) must never trigger rules or waivers.
    raw_src = r'''
fn demo() {
    let a = r"foo .unwrap() _ => let _ = #[allow(dead_code)] serde_json::Value";
    let b = r#"bar "#; // wait: closed cleanly on next line
    let c = r##"baz "# .unwrap() _ => let _ = "// simplicity:allow unwrap_prod — fake""##;
    let d = br#"bytes .unwrap()"#;
    let e = cr#"cstr .unwrap()"#;
    let r#match = 1;
    let r#type = 2;
    let _ = (a, b, c, d, e, r#match, r#type);
}
'''
    # Only the last `let _ =` is real code.
    assert counts_for("crates/aere-demo/src/lib.rs", raw_src) == {"let_underscore_drop": 1}, (
        f"raw string test failed: {counts_for('crates/aere-demo/src/lib.rs', raw_src)}"
    )

    # 2. Nested block comments and line comments must never trigger rules.
    comment_src = '''
fn demo() {
    // .unwrap() _ => let _ = #[allow(dead_code)] serde_json::Value
    /* outer /* inner .unwrap() */ still comment _ => let _ = */
    let x = Some(1).unwrap_or(0);
    let _keep = x;
}
'''
    assert counts_for("crates/aere-demo/src/lib.rs", comment_src) == {}

    # 3. Char literals '/', '"', '\'', '\\', b'"', and lifetimes must not confuse lexing.
    char_src = r'''
fn parse<'a, 'static_like>(s: &'a str) -> char {
    let _slash = '/';
    let _quote = '"';
    let _esc_q = '\'';
    let _esc_b = '\\';
    let _byte_q = b'"';
    let _hex = '\x41';
    let _uni = '\u{1F600}';
    let _block_open = "/* not a comment .unwrap()";
    s.chars().next().unwrap()
}
'''
    assert counts_for("crates/aere-demo/src/lib.rs", char_src) == {"unwrap_prod": 1}

    # 4. Normal strings with escaped quotes and backslashes.
    str_src = r'''
fn s() {
    let _a = "hello \" .unwrap() \" world";
    let _b = "trailing backslash \\"; let _c = Some(1).unwrap();
}
'''
    assert counts_for("crates/aere-demo/src/lib.rs", str_src) == {"unwrap_prod": 1}

    # 5. #[cfg(test)] mod tests { ... } exclusion, declaration-only mod, and cfg(any(...)).
    cfg_test_src = '''
fn before() {
    let _a = Some(1).unwrap();
}

#[cfg(test)]
#[allow(dead_code)]
mod tests {
    fn helper() {
        let s = "{ unbalanced in string";
        let r = r#"} also unbalanced"#;
        let _x = (s, r, Some(1).unwrap());
        let _ = 1;
    }
}

#[cfg(test)]
mod external_tests;

#[cfg(test)]
pub fn test_helper() -> i32 {
    Some(1).unwrap()
}

#[cfg(test)]
impl Demo {
    fn only_in_tests() {
        Some(2).unwrap();
    }
}

#[allow(dead_code)]
#[cfg(test)]
fn attr_before_cfg_test() {
    Some(1).unwrap();
}

#[cfg(test)]
fn where_const_brace<T>()
where
    T: Trait<{ 1 }>,
{
    Some(1).unwrap();
}

#[cfg(test)]
use std::collections::{HashMap, HashSet};

#[cfg(test)]
const TEST_FLAG: bool = 1 < 2;

#[cfg(test)]
const TEST_CFG: Cfg = Cfg { a: 1 };

fn after() {
    let _b = Some(2).unwrap();
}

#[cfg(all(test, unix))]
mod unix_tests {
    fn t() { Some(1).unwrap(); }
}

#[cfg(any(test, feature = "test-support"))]
mod shared_support {
    pub fn s() { Some(1).unwrap(); }
}
'''
    assert counts_for("crates/aere-demo/src/lib.rs", cfg_test_src) == {"unwrap_prod": 3}

    # 5b. Test-only const comparison must terminate at `;` and not swallow following prod code.
    const_cmp_src = '''
#[cfg(test)]
const SMALL: bool = 1 < 2;
fn prod() { Some(1).unwrap(); }
const END: bool = 2 > 1;
'''
    assert counts_for("crates/loft-demo/src/lib.rs", const_cmp_src) == {"unwrap_prod": 1}

    # 5c. Inline comment on `#[cfg(test)] mod tests;` must not waive next production line.
    mod_decl_waiver_src = '''#[cfg(test)] mod tests; // simplicity:allow unwrap_prod -- test only
fn prod() { Some(1).unwrap(); }
'''
    assert counts_for("crates/loft-demo/src/lib.rs", mod_decl_waiver_src) == {"unwrap_prod": 1}

    # 6. Test paths skipped.
    assert is_test_path("crates/aere-foo/tests/integration.rs")
    assert is_test_path("crates/aere-foo/src/tests/unit.rs")
    assert is_test_path("crates/loft-core/src/project_tests/artifacts.rs")
    assert is_test_path("crates/aere-foo/src/foo_tests.rs")
    assert is_test_path("crates/aere-foo/src/mytests.rs")
    assert not is_test_path("crates/aere-foo/src/lib.rs")
    assert counts_for("crates/aere-foo/src/foo_tests.rs", "fn t() { Some(1).unwrap(); }") == {}

    # 7. bool_soup: 3 bools OK, 4 bools fails (named, tuple, Fn() bounds, const exprs).
    bool_src = '''
struct OkFlags {
    a: bool,
    b: bool,
    c: bool,
    d: Option<bool>,
    // e: bool,
}
struct OkTuple(bool, bool, bool);
struct BadFlags {
    pub a: bool,
    b: bool,
    #[serde(default)]
    pub(crate) c: bool,
    d: bool,
}
struct GenericBad<T: Clone> where T: Send {
    a: bool,
    b: bool,
    c: bool,
    d: bool,
    inner: Vec<T>,
}
struct TupleBad(bool, bool, bool, bool);
struct TupleGenericBad<T>(pub bool, #[serde(default)] bool, pub(crate) bool, bool, T) where T: Send;
struct FnBoundBad<F> where F: Fn() -> bool {
    a: bool,
    b: bool,
    c: bool,
    d: bool,
    f: F,
}
struct ConstFieldBad {
    x: Arr<{ 1 < 2 }>,
    a: bool,
    b: bool,
    c: bool,
    d: bool,
}
struct Unit;
'''
    assert counts_for("crates/loft-demo/src/lib.rs", bool_src) == {"bool_soup": 6}, (
        f"bool_soup test failed: {counts_for('crates/loft-demo/src/lib.rs', bool_src)}"
    )

    # 8. wildcard_arm & let_underscore_drop & json_value_domain scoping (aere-* vs loft-*).
    scope_src = '''
fn f(x: Option<i32>, v: serde_json::Value) {
    let _ = v;
    match x {
        Some(1) | Some(2) => {}
        Some(_) => {}
        _ => {}
    }
}
'''
    assert counts_for("crates/aere-demo/src/lib.rs", scope_src) == {
        "wildcard_arm": 1,
        "let_underscore_drop": 1,
        "json_value_domain": 1,
    }
    assert counts_for("crates/loft-demo/src/lib.rs", scope_src) == {}

    # 9. allow_no_reason: bare fails, reason arg or comment or #[expect] passes.
    allow_src = '''
#![allow(unused_imports)]
#[allow(dead_code)]
fn bad() {}

#[allow(dead_code, reason = "used on Windows")]
fn ok_attr() {}

#[expect(dead_code, reason = "kept for parity")]
fn ok_expect() {}

#[allow(dead_code)] // called from C shim
fn ok_inline() {}

// Needed when building without web feature
#[allow(dead_code)]
fn ok_above() {}
'''
    assert counts_for("crates/loft-demo/src/lib.rs", allow_src) == {"allow_no_reason": 2}

    # 10. unwrap_prod ignores unwrap_or* methods.
    unwrap_src = '''
fn u(o: Option<i32>) -> i32 {
    let _a = o.unwrap_or(0);
    let _b = o.unwrap_or_else(|| 1);
    let _c = o.unwrap_or_default();
    let _d = o.unwrap_err();
    o.unwrap()
}
'''
    assert counts_for("crates/loft-demo/src/lib.rs", unwrap_src) == {"unwrap_prod": 1}

    # 11. file_too_long: 800 lines ok, 801 lines fails, header waiver ok, test-only waiver rejected.
    assert counts_for("crates/loft-demo/src/ok.rs", "let x = 1;\n" * 800) == {}
    assert counts_for("crates/loft-demo/src/big.rs", "let x = 1;\n" * 801) == {"file_too_long": 1}
    waived_big = "// simplicity:allow file_too_long — generated lookup table\n" + ("let x = 1;\n" * 805)
    assert counts_for("crates/loft-demo/src/wbig.rs", waived_big) == {}
    test_waived_big = (
        "#[cfg(test)]\nmod tests {\n// simplicity:allow file_too_long — test only\n}\n"
        + ("let x = 1;\n" * 801)
    )
    assert counts_for("crates/loft-demo/src/twbig.rs", test_waived_big) == {"file_too_long": 1}

    # 12. Lexed-comment-only waivers (fake waiver inside string or #[cfg(test)] block fails to waive!).
    waiver_src = '''
fn w() {
    // simplicity:allow unwrap_prod — validated invariant
    let _a = Some(1).unwrap();
    let _b = Some(2).unwrap(); // simplicity:allow unwrap_prod — static literal
    // simplicity:allow unwrap_prod
    let _c = Some(3).unwrap();
    let _fake = "// simplicity:allow unwrap_prod — fake inside string";
    let _d = Some(4).unwrap();
}
#[cfg(test)]
mod t {
} // simplicity:allow unwrap_prod — test-only comment
fn after_t() { Some(5).unwrap(); }
'''
    assert counts_for("crates/loft-demo/src/lib.rs", waiver_src) == {"unwrap_prod": 3}

    # 13. Per-file budget ratchet prevents moving bloat from file A to file B.
    bud = build_budget({"unwrap_prod": {"crates/a/src/a.rs": 2}})
    cur = {"unwrap_prod": {"crates/a/src/a.rs": 1, "crates/b/src/b.rs": 1}}
    errs, imp = check_against_budget(cur, bud, [])
    assert len(errs) == 1 and "crates/b/src/b.rs" in errs[0] and imp == 1

    # 14. --against=<ref> ratchet in an isolated temporary git repository.
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        git_id = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
        subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
        rs = repo / "crates/aere-sample/src/lib.rs"
        rs.parent.mkdir(parents=True)
        rs.write_text("pub fn ok() -> i32 { Some(1).unwrap() }\n", encoding="utf-8")
        subprocess.run(["git", "add", "."], cwd=repo, check=True)
        subprocess.run(["git", *git_id, "commit", "-qm", "base"], cwd=repo, check=True)

        # Same count passes.
        rc, errs = check_against_ref(repo, "HEAD")
        assert rc == 0 and not errs, f"expected pass, got {rc} {errs}"

        # Lower count passes.
        rs.write_text("pub fn ok() -> i32 { Some(1).unwrap_or(0) }\n", encoding="utf-8")
        rc, errs = check_against_ref(repo, "HEAD")
        assert rc == 0 and not errs

        # Regression in existing file fails.
        rs.write_text("pub fn ok() -> i32 { Some(1).unwrap() + Some(2).unwrap() }\n", encoding="utf-8")
        rc, errs = check_against_ref(repo, "HEAD")
        assert rc == 1 and any("unwrap_prod" in e for e in errs), f"expected fail, got {rc} {errs}"

        # Restore existing file, add new violating file -> fails.
        rs.write_text("pub fn ok() -> i32 { Some(1).unwrap() }\n", encoding="utf-8")
        new_rs = repo / "crates/aere-sample/src/new_file.rs"
        new_rs.write_text("pub fn bad() { let _ = 42; }\n", encoding="utf-8")
        rc, errs = check_against_ref(repo, "HEAD")
        assert rc == 1 and any("let_underscore_drop" in e for e in errs), f"expected fail, got {rc} {errs}"

        # Invalid ref returns error code 2.
        rc, errs = check_against_ref(repo, "does-not-exist-ref")
        assert rc == 2 and errs

    print("check-simplicity self-test: 14/14 groups passed")
    return 0


def parse_args(argv: Iterable[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Rust simplicity ratchet gate for aere-agents.")
    parser.add_argument("--update", action="store_true", help="Rewrite tools/simplicity-budget.json from current scan.")
    parser.add_argument("--against", metavar="REF", help="Ratchet changed files under crates/ against git REF.")
    parser.add_argument("--self-test", action="store_true", help="Run built-in unit tests.")
    parser.add_argument("--report-violations", action="store_true", help="Print all current violations.")
    return parser.parse_args(list(argv))


def main(argv: Iterable[str]) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()

    root = Path(__file__).resolve().parent.parent
    budget_path = root / BUDGET_REL

    if args.against:
        rc, errors = check_against_ref(root, args.against)
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        if rc == 0:
            print(f"==> Simplicity ratchet vs {args.against}: ok (0 regressions)")
        return rc

    counts, all_violations = scan_repo(root)

    if args.update:
        budget = build_budget(counts)
        budget_path.write_text(json.dumps(budget, indent=2) + "\n", encoding="utf-8")
        print(_format_summary(counts))
        print(f"Wrote {BUDGET_REL}")
        return 0

    if args.report_violations:
        for rel, v in all_violations:
            print(f"{rel}:{v.line}: [{v.rule}] {v.detail}")

    if not budget_path.is_file():
        print(f"error: missing {BUDGET_REL}; run with --update to generate baseline", file=sys.stderr)
        return 2

    budget = json.loads(budget_path.read_text(encoding="utf-8"))
    errors, improvements = check_against_budget(counts, budget, all_violations)
    print(_format_summary(counts))
    if errors:
        print("", file=sys.stderr)
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        print(
            "\nFix new violations or add a scoped comment waiver: "
            "`// simplicity:allow <rule> — <reason>`.",
            file=sys.stderr,
        )
        return 1

    if improvements > 0:
        print(f"==> Simplicity ratchet: ok ({improvements} below budget; run --update to tighten)")
    else:
        print("==> Simplicity ratchet: ok (matches budget)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
