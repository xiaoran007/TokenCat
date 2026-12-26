import json
import os
import sqlite3
import subprocess
import sys

import pytest
from typer.testing import CliRunner

from conftest import PRIVATE_BODY, PRIVATE_ID, TIME
from tokencat.cli import app

runner = CliRunner()
WINDOW = ["--since", "2026-10-02", "--until", "2026-10-02"]


def database(root):
    root.mkdir(parents=True)
    with sqlite3.connect(root / "state.db") as db:
        db.executescript("""
            CREATE TABLE sessions(id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT);
            CREATE TABLE session_model_usage(session_id TEXT, model TEXT, billing_provider TEXT,
                task TEXT, api_call_count INTEGER, input_tokens INTEGER, output_tokens INTEGER,
                cache_read_tokens INTEGER, cache_write_tokens INTEGER, reasoning_tokens INTEGER,
                last_seen REAL, billing_base_url TEXT);
        """)
        db.execute("INSERT INTO sessions VALUES(?,NULL,?)", (PRIVATE_ID, PRIVATE_BODY))
        db.execute("""INSERT INTO session_model_usage VALUES(
            ?, 'deepseek-flash','deepseek','',2,100,50,1000,0,30,?,?)""",
            (PRIVATE_ID, TIME / 1000, PRIVATE_BODY))


def report(*args):
    result = runner.invoke(app, [*args, *WINDOW, "--provider", "hermes", "--json"])
    assert result.exit_code == 0, result.output
    for value in (PRIVATE_ID, PRIVATE_BODY, "PRIVATE_PROFILE", "PRIVATE_HOST"):
        assert value not in result.stdout
    payload = json.loads(result.stdout)
    assert payload["filters"]["providers"] == ["hermes"]
    assert [row["provider"] for row in payload["providers"]] == ["hermes"]
    return payload["summary"]


def test_local_hermes_home_profiles_and_output_breakdown(source_home, monkeypatch):
    root = source_home / "custom"
    monkeypatch.setenv("HERMES_HOME", str(root))
    database(root)
    database(root / "profiles/PRIVATE_PROFILE")
    summary = report()
    assert summary["overview"]["session_count"] == 2
    tokens = summary["overview"]["token_totals"]
    assert tokens["total"] == 2300
    assert tokens["output"] == 40 and tokens["reasoning"] == 60
    assert tokens["cached"] == 2000
    assert summary["pricing"]["coverage"]["priced_tokens"] == 2300
    assert summary["daily"][0]["token_totals"] == tokens
    assert summary["top_models"][0]["model"] == "deepseek-flash"
    monkeypatch.setenv("HERMES_HOME", str(root / "profiles/PRIVATE_PROFILE"))
    assert report("dashboard", "--no-price")["overview"]["token_totals"] == tokens


def test_ssh_uses_shared_read_only_projection_then_reuses_ledger(source_home, tmp_path, monkeypatch):
    remote = tmp_path / "vm"
    database(remote / "profiles/PRIVATE_PROFILE")
    calls = []
    run = subprocess.run

    def ssh(command, **kwargs):
        assert command[0] == "ssh" and command[-3:-1] == ["--", "PRIVATE_HOST"]
        assert "BatchMode=yes" in command and "StrictHostKeyChecking=yes" in command
        assert "mode=ro" in kwargs["input"] and "query_only=ON" in kwargs["input"]
        assert "billing_base_url" not in kwargs["input"] and "messages" not in kwargs["input"]
        calls.append(command)
        result = run([sys.executable, "-I", "-B", "-S", "-"], env=dict(os.environ, HERMES_HOME=str(remote)), **kwargs)
        assert PRIVATE_BODY not in result.stdout
        return result

    monkeypatch.setattr(subprocess, "run", ssh)
    summary = report("--hermes-ssh", "PRIVATE_HOST")
    assert summary["overview"]["token_totals"]["total"] == 1150
    assert report("dashboard", "--hermes-ssh", "PRIVATE_HOST")["overview"] == summary["overview"]
    monkeypatch.setenv("TOKENCAT_HERMES_SSH", "PRIVATE_HOST")
    assert report("pricing", "show")["pricing"]["coverage"]["total_tokens"] == 1150
    excluded = runner.invoke(app, [*WINDOW, "--provider", "claude", "--json"])
    assert excluded.exit_code == 0
    monkeypatch.delenv("TOKENCAT_HERMES_SSH")
    assert report()["overview"] == summary["overview"]
    assert len(calls) == 3


@pytest.mark.parametrize("host", ["-oProxyCommand=invalid", "host;echo", "host with spaces"])
def test_invalid_ssh_target_is_rejected_before_execution(source_home, monkeypatch, host):
    monkeypatch.setattr(subprocess, "run", lambda *a, **kw: pytest.fail("Unexpected SSH command"))
    result = runner.invoke(app, ["--hermes-ssh", host, "--json"])
    assert result.exit_code != 0
    assert not (source_home / ".tokencat").exists()


def test_ssh_error_does_not_print_untrusted_output(source_home, monkeypatch):
    monkeypatch.setattr(subprocess, "run", lambda *a, **kw: subprocess.CompletedProcess([], 255, PRIVATE_BODY))
    result = runner.invoke(app, ["--hermes-ssh", "host", "--json"])
    assert result.exit_code == 1
    assert "Hermes SSH usage query failed" in result.output
    assert PRIVATE_BODY not in result.output
