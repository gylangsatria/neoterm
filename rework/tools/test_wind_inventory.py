#!/usr/bin/env python3
"""Self-check for wind_inventory: python3 re/tools/test_wind_inventory.py"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wind_inventory as w

# --- JSONC normaliser -------------------------------------------------------
assert json.loads(w.strip_comments('{"a":"http://x // not a comment",}')) == {"a": "http://x // not a comment"}
assert json.loads(w.strip_comments('{ // c\n "a": 1, /* c */ }')) == {"a": 1}
assert json.loads(w.strip_comments('{"a": "line1\nline2"}')) == {"a": "line1\nline2"}
assert json.loads(w.strip_comments('{"a": 1 //,\n}')) == {"a": 1}
assert json.loads(w.strip_comments('\ufeff{"a": 1}')) == {"a": 1}

# --- real assets -----------------------------------------------------------
acts = w.load_asset(os.path.join(w.APP, "global", "wind.actions"))
assert isinstance(acts, dict) and len(acts) > 500, len(acts or {})

cfg = w.load_asset(os.path.join(w.APP, "global", "wind.config"))
assert "application.scrollbackLimit" in cfg or "application.themeGui" in cfg

term = w.load_asset(os.path.join(w.APP, "terminal", "terms", "xterm-256color.term"))
assert sorted(term) == ["deviceAttributes", "input", "output"], sorted(term)

telnet = w.load_asset(os.path.join(w.APP, "terminal", "protocols", "telnet.protocol"))
assert "IAC" in telnet["protocol"]["refs"]

applet = w.load_asset(os.path.join(w.APP, "terminal", "applets", "sysmon", "linux", "sysmon.applet"))
assert applet["type"] == "button" and "init" in applet

# --- sensitive values must be masked in the history dump -------------------
if os.path.exists(os.path.join(w.PROFILE, "default.v10", "terminal", "reopen.history")):
    w.cmd_history(None)
    dumped = json.load(open(os.path.join(w.OUT, "history.json")))
    assert all("<blob>" in v or len(v) < 24
               for f in dumped.values() for v in f["ascii"] if "@" not in v)

print("ok: %d actions, normaliser + asset parsers verified" % len(acts))
