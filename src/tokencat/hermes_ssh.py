"""Fetch only the Rust core's Hermes usage projection from an explicit SSH host."""
from __future__ import annotations

import re
import subprocess

from tokencat.engine import load_native

# Use the managed Hermes environment on the host. No remote files are installed.
_COMMAND = 'set -- "$HOME"/.hermes/installs/*/environments/*/venv/bin/python\nexec "$1" -I -B -S -'
_READER = """
import os
from contextlib import closing
from pathlib import Path
import sqlite3

root = Path(os.environ.get("HERMES_HOME") or Path.home() / ".hermes").expanduser()
paths = [root / "state.db", *root.glob("profiles/*/state.db")]
found = False
for path in paths:
    if not path.is_file():
        continue
    found = True
    profile = path.parent.name if path.parent.parent.name == "profiles" else ""
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=2)) as db:
        db.execute("PRAGMA query_only=ON")
        for (row,) in db.execute(sql, (profile,)):
            print(row)
if not found:
    raise SystemExit(2)
"""


def read_hermes_ssh(host: str) -> str:
    if not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_@.-]*", host):
        raise ValueError("Use an SSH host alias or user@hostname for --hermes-ssh.")
    script = f"sql = {load_native().HERMES_USAGE_SQL!r}\n" + _READER
    try:
        result = subprocess.run(
            ["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
             "-o", "ForwardAgent=no", "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=8",
             "--", host, _COMMAND],
            input=script, encoding="utf-8", stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30,
        )
    except subprocess.TimeoutExpired as exc:
        raise RuntimeError("Hermes SSH usage query timed out.") from exc
    if result.returncode:
        raise RuntimeError(f"Hermes SSH usage query failed (exit {result.returncode}). "
                           "Check SSH access, the managed Hermes environment and state.db.")
    return result.stdout
