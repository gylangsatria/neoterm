#!/usr/bin/env python3
"""Read-only RE inventory for WindTerm 2.7.0.

Usage: python3 re/tools/wind_inventory.py <elf|api|actions|options|formats|profile|history|all>

Writes JSON into re/out/ and prints a one-line summary per step.
Nothing in the installation is modified.
"""
import glob
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def find_app():
    """Resolve the WindTerm install. Originally this script lived at
    <install>/re/tools/, so APP was simply ROOT's parent; accept an explicit
    WINDTERM_APP and scan the two directories above ROOT as well."""
    env = os.environ.get("WINDTERM_APP")
    if env and os.path.isfile(os.path.join(env, "WindTerm")):
        return env
    for base in (os.path.dirname(ROOT), os.path.dirname(os.path.dirname(ROOT))):
        for cand in sorted(glob.glob(os.path.join(base, "WindTerm*"))
                           + glob.glob(os.path.join(base, "*", "WindTerm*"))):
            if os.path.isfile(os.path.join(cand, "WindTerm")):
                return cand
    return os.path.dirname(ROOT)


APP = find_app()
OUT = os.path.join(ROOT, "out")
EXE = os.path.join(APP, "WindTerm")
PROFILE = os.path.expanduser("~/.wind/profiles")
SKIP_DIRS = {"lib", "temp", "re"}
ASSET_EXT = (".actions", ".keymaps", ".variables", ".config", ".applet", ".appletbar",
             ".complete", ".outline", ".fold", ".pair", ".system", ".lexer", ".term",
             ".protocol", ".theme", ".palette", ".locale", ".command")


def save(name, data):
    os.makedirs(OUT, exist_ok=True)
    with open(os.path.join(OUT, name), "w", encoding="utf-8") as f:
        json.dump(data, f, indent=1, sort_keys=True, ensure_ascii=False)
    return os.path.join(OUT, name)


def strip_comments(text):
    """Normalise WindTerm's loose JSON: drop BOM, // and /* */ comments (even
    comments that swallow a comma), escape raw CR/LF/TAB inside strings and
    remove trailing commas. All assets are parsed with this first."""
    out, i, n, quote = [], 0, len(text), None
    while i < n:
        c = text[i]
        if quote:
            if c == "\\" and i + 1 < n:
                out.append(text[i:i + 2])
                i += 2
                continue
            if c == quote:
                quote = None
                out.append(c)
            elif c in "\r\n\t":
                out.append({"\r": "\\r", "\n": "\\n", "\t": "\\t"}[c])
            else:
                out.append(c)
            i += 1
            continue
        if c in "\"'":
            quote = c
            out.append(c)
            i += 1
            continue
        if text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
            continue
        if text.startswith("/*", i):
            j = text.find("*/", i + 2)
            i = n if j < 0 else j + 2
            continue
        out.append(c)
        i += 1
    return drop_trailing_commas("".join(out).lstrip("\ufeff"))


def drop_trailing_commas(text):
    """Second pass: remove commas that precede only whitespace + } / ]."""
    out, i, n, quote = [], 0, len(text), None
    while i < n:
        c = text[i]
        if quote:
            out.append(c)
            if c == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if c == quote:
                quote = None
            i += 1
            continue
        if c in "\"'":
            quote = c
        elif c == ",":
            j = i + 1
            while j < n and text[j] in " \t\r\n":
                j += 1
            if j < n and text[j] in "}]":
                i += 1
                continue
        out.append(c)
        i += 1
    return "".join(out)


def load_asset(path):
    """JSONC first, YAML second (WindTerm ships both)."""
    with open(path, encoding="utf-8", errors="replace") as f:
        raw = f.read()
    try:
        return json.loads(strip_comments(raw))
    except ValueError:
        try:
            import yaml
            return yaml.safe_load(raw)
        except Exception:
            return None


def assets():
    for base, dirs, files in os.walk(APP):
        dirs[:] = [d for d in dirs if d not in SKIP_DIRS and not d.startswith(".")]
        for name in files:
            if name.endswith(ASSET_EXT):
                yield os.path.join(base, name)


def rel(path):
    return os.path.relpath(path, APP)


def sh(*args):
    return subprocess.run(args, capture_output=True, text=True).stdout


ROOTS = ("application", "window", "text", "view", "session", "terminal", "host", "file",
         "filer", "transfer", "clipboard", "dialog", "editor", "tmux", "trigger",
         "applet", "shell", "king", "button", "action", "menu", "toolbar", "statusbar",
         "process", "serial", "modem", "proxy", "scheme")
MEMBER = re.compile(r"\b(%s)\s*\.\s*([A-Za-z_]\w*)" % "|".join(ROOTS))
OPTION = re.compile(r"^(?:%s)\.[a-z][A-Za-z0-9.]{2,}$" % "|".join(ROOTS + ("onekey",)))
MASK = re.compile(r"[A-Za-z0-9+/=_-]{24,}")


def cmd_elf(_):
    needed = re.findall(r"\(NEEDED\).*?\[(.+?)\]", sh("readelf", "-d", EXE))
    sections = [l.split()[1] for l in sh("readelf", "-S", EXE).splitlines()
                if re.match(r"\s*\[\s*\d+\]", l)]
    strings = sh("strings", "-n", "6", EXE)
    data = {
        "file": sh("file", EXE).strip(),
        "needed": needed,
        "dynsym_count": len(sh("nm", "-D", EXE).splitlines()),
        "sections": sections,
        "comment": sorted(set(re.findall(r"GCC: \([^)]+\) [\w.\- ]+",
                                         sh("objdump", "-s", "-j", ".comment", EXE)))),
        "qt_version": (re.findall(r"Qt 5\.\d+\.\d+", strings) or [""])[0],
        "build_paths": sorted(set(re.findall(r"/mnt/hgfs/\S+", strings))),
    }
    print("elf:", save("elf.json", data))


def cmd_api(_):
    found = {}
    for path in assets():
        try:
            text = open(path, encoding="utf-8", errors="replace").read()
        except OSError:
            continue
        for root, member in MEMBER.findall(text):
            found.setdefault(root, {}).setdefault(member, set()).add(rel(path))
    data = {r: {m: sorted(v) for m, v in sorted(ms.items())} for r, ms in sorted(found.items())}
    print("api:", save("script_api.json", data),
          "roots=%d members=%d" % (len(data), sum(len(v) for v in data.values())))


def cmd_actions(_):
    acts = load_asset(os.path.join(APP, "global", "wind.actions")) or {}
    data = {k: {"text": v.get("text", ""),
                "kind": "script" if "script" in v else "action",
                "target": v.get("action", "")} for k, v in acts.items() if isinstance(v, dict)}
    print("actions:", save("actions.json", data), "count=%d" % len(data))


def cmd_options(_):
    groups = {}
    for s in sh("strings", "-n", "6", EXE).splitlines():
        if OPTION.match(s):
            groups.setdefault(s.split(".")[0], set()).add(s)
    data = {g: sorted(v) for g, v in sorted(groups.items())}
    print("options:", save("options.json", data),
          "groups=%d keys=%d" % (len(data), sum(len(v) for v in data.values())))


def cmd_formats(_):
    data = {}
    for path in assets():
        ext = os.path.splitext(path)[1]
        entry = data.setdefault(ext, {"count": 0, "samples": [], "keys": {}})
        entry["count"] += 1
        if len(entry["samples"]) < 3:
            entry["samples"].append(rel(path))
            obj = load_asset(path)
            if isinstance(obj, dict):
                entry["keys"][rel(path)] = sorted(obj)[:40]
            elif isinstance(obj, list) and obj and isinstance(obj[0], dict):
                entry["keys"][rel(path)] = sorted(obj[0])[:40]
    print("formats:", save("formats.json", data), "exts=%d" % len(data))


def walk_keys(obj, prefix="", depth=0):
    if depth > 1 or not isinstance(obj, dict):
        yield prefix, type(obj).__name__
        return
    for k, v in obj.items():
        yield from walk_keys(v, "%s.%s" % (prefix, k) if prefix else k, depth + 1)


def cmd_profile(_):
    data = {}
    for base, _, files in os.walk(PROFILE):
        for name in sorted(files):
            path = os.path.join(base, name)
            key = os.path.relpath(path, PROFILE)
            raw = open(path, "rb").read()
            if raw.lstrip(b"\xef\xbb\xbf")[:1] in (b"[", b"{"):
                obj = load_asset(path)
                if isinstance(obj, list):
                    obj = obj[0] if obj and isinstance(obj[0], dict) else {}
                obj = obj if isinstance(obj, dict) else {}
                data[key] = {
                    "kind": "json",
                    "bytes": len(raw),
                    "keys": dict(walk_keys(obj)),
                    "encrypted_fields": sorted(k for k, v in obj.items()
                                               if isinstance(v, str) and len(v) > 60
                                               and " " not in v),
                }
            else:
                text = raw.decode("latin-1")
                data[key] = {"kind": "binary", "bytes": len(raw),
                             "strings": sorted({MASK.sub("<blob>", s)
                                                for s in re.findall(r"[ -~]{6,}", text)})[:40]}
    print("profile:", save("profile.json", data), "files=%d" % len(data))


def cmd_history(_):
    data = {}
    for key in ("global/reopen.history", "terminal/reopen.history"):
        path = os.path.join(PROFILE, "default.v10", key)
        if not os.path.exists(path):
            continue
        raw = open(path, "rb").read().decode("latin-1")
        utf16 = [s[::2] for s in re.findall("(?:[ -~]\x00){3,}", raw)]
        data[key] = {"bytes": len(raw),
                     "ascii": [MASK.sub("<blob>", s) for s in re.findall(r"[ -~]{4,}", raw)],
                     "utf16_keys": [MASK.sub("<blob>", s) for s in utf16]}
    print("history:", save("history.json", data), "files=%d" % len(data))


COMMANDS = {"elf": cmd_elf, "api": cmd_api, "actions": cmd_actions, "options": cmd_options,
            "formats": cmd_formats, "profile": cmd_profile, "history": cmd_history}


def main():
    wanted = sys.argv[1:] or ["all"]
    if wanted == ["all"]:
        wanted = list(COMMANDS)
    for name in wanted:
        if name not in COMMANDS:
            sys.exit("unknown command: %s (choose %s)" % (name, ", ".join(COMMANDS)))
        COMMANDS[name](None)


if __name__ == "__main__":
    main()
