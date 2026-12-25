import io
import json
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.error import HTTPError

import pytest
from typer.testing import CliRunner

from tokencat import catalog
from tokencat.cli import app
from tokencat.engine import load_native

runner = CliRunner()
WINDOW = ["--since", "2026-10-02", "--until", "2026-10-02"]
PRICES = b"""{"claude-sonnet-4-6": {
    "litellm_provider":"anthropic", "input_cost_per_token":0.001,
    "cache_read_input_token_cost":0.0001, "output_cost_per_token":0.002
}}"""


def download(monkeypatch, content=PRICES, status=200, etag=None):
    requests = []

    def fetch(request, *, timeout):
        assert request.full_url == load_native().LITELLM_SOURCE and timeout > 0
        requests.append(request)
        headers = {"ETag": etag} if etag else {}
        if status == 304:
            raise HTTPError(request.full_url, 304, "Not Modified", headers, io.BytesIO())
        response = io.BytesIO(content)
        response.status = status
        response.headers = headers
        return response
    monkeypatch.setattr(catalog, "urlopen", fetch)
    return requests


@pytest.fixture
def clock(monkeypatch):
    now = datetime(2026, 10, 2, 12, tzinfo=timezone.utc)
    monkeypatch.setattr(catalog, "local_now", lambda: now)

    def advance(seconds):
        nonlocal now
        now += timedelta(seconds=seconds)
        return now.isoformat()
    return advance


def invoke_json(*args):
    result = runner.invoke(app, [*args, "--json"])
    assert result.exit_code == 0, result.output
    return json.loads(result.stdout)


@pytest.mark.parametrize("command", [[], ["dashboard"], ["pricing", "show"]])
def test_first_priced_report_refreshes_and_uses_download_immediately(source_home, monkeypatch, clock, command):
    requests = download(monkeypatch, etag='"v1"')
    first = invoke_json(*command, *WINDOW)["summary"]["pricing"]
    assert first["coverage"]["estimated_cost"]["total_cost"] == pytest.approx(0.29)
    assert first["catalog"]["checked_at"] == first["catalog"]["refreshed_at"] == clock(0)
    assert len(requests) == 1
    clock(86399)
    invoke_json(*WINDOW)
    assert len(requests) == 1
    checked = clock(1)
    unchanged = download(monkeypatch, status=304)
    report = invoke_json("pricing", "show", *WINDOW)
    assert report["warnings"] == []
    assert len(unchanged) == 1
    assert unchanged[0].get_header("If-none-match") == '"v1"'
    active = report["summary"]["pricing"]["catalog"]
    assert active["checked_at"] == checked
    assert active["refreshed_at"] == first["catalog"]["refreshed_at"]
    clock(86399)
    invoke_json("dashboard", *WINDOW)
    assert len(unchanged) == 1
    next_check = clock(1)
    changed = download(monkeypatch, PRICES.replace(b"0.001,", b"0.002,"), etag='"v2"')
    updated = invoke_json(*WINDOW)["summary"]["pricing"]
    assert changed[0].get_header("If-none-match") == '"v1"'
    assert updated["catalog"]["refreshed_at"] == next_check
    assert updated["coverage"]["estimated_cost"]["total_cost"] == pytest.approx(0.39)


def test_auto_failure_preserves_prices_and_retries_after_ten_minutes(source_home, monkeypatch, clock):
    download(monkeypatch)
    first = invoke_json("pricing", "refresh")["summary"]["pricing"]["catalog"]
    path = catalog.catalog_path(source_home)
    before = path.read_bytes()
    clock(86400)
    failed = download(monkeypatch, b"{}")
    report = invoke_json(*WINDOW)
    assert "Automatic price refresh failed" in report["warnings"][0]
    assert report["summary"]["pricing"]["catalog"]["checked_at"] == first["checked_at"]
    assert report["summary"]["pricing"]["coverage"]["estimated_cost"]["total_cost"] == pytest.approx(0.29)
    assert path.read_bytes() == before
    clock(599)
    invoke_json(*WINDOW)
    assert len(failed) == 1
    retried = clock(1)
    download(monkeypatch)
    assert invoke_json(*WINDOW)["summary"]["pricing"]["catalog"]["checked_at"] == retried


def test_first_run_offline_keeps_bundled_prices_and_manual_retry_bypasses_wait(source_home, monkeypatch, clock):
    offline = invoke_json(*WINDOW)
    assert "offline" in offline["warnings"][0]
    assert offline["summary"]["pricing"]["catalog"]["checked_at"] is None
    assert offline["summary"]["pricing"]["coverage"]["priced_tokens"] == 1050
    assert not catalog.catalog_path(source_home).exists()
    requests = download(monkeypatch)
    clock(60)
    invoke_json(*WINDOW)
    assert not requests
    invoke_json("pricing", "refresh")
    invoke_json("pricing", "refresh")
    invoke_json(*WINDOW)
    assert len(requests) == 2


def test_no_price_and_help_skip_refresh_state(source_home, monkeypatch):
    requests = download(monkeypatch)
    invoke_json("--no-price", *WINDOW)
    invoke_json("dashboard", "--no-price", *WINDOW)
    assert runner.invoke(app, ["pricing", "--help"]).exit_code == 0
    assert not requests
    assert not catalog.catalog_path(source_home).parent.exists()


def test_concurrent_first_checks_share_one_download(source_home, monkeypatch, clock):
    requests = download(monkeypatch)
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda _: catalog.refresh_if_due(), range(4)))
    assert results == [(clock(0), None)] * 4
    assert len(requests) == 1


def test_previous_cli_snapshot_uses_retrieval_time_until_first_check(source_home, monkeypatch, clock):
    path = catalog.catalog_path(source_home)
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"tokencat_litellm_cache": 1, "catalog": PRICES.decode(),
                                "retrieved_at": clock(0)}))
    requests = download(monkeypatch)
    clock(86399)
    invoke_json(*WINDOW)
    assert not requests
    clock(1)
    invoke_json(*WINDOW)
    assert len(requests) == 1
    assert requests[0].get_header("If-none-match") is None


def test_refresh_validates_without_scanning_and_dashboards_reuse_prices_offline(source_home, monkeypatch):
    path = catalog.catalog_path(source_home)
    legacy = path.with_name("catalog.json")
    legacy.parent.mkdir(parents=True)
    legacy.write_text("LEGACY_CACHE_SENTINEL")
    download(monkeypatch)
    refreshed = invoke_json("pricing", "refresh")["summary"]["pricing"]
    assert refreshed["coverage"] is None
    assert refreshed["catalog"]["model_count"] == 1
    assert refreshed["catalog"]["cache_path"] == str(path)
    assert json.loads(path.read_text())["catalog"] == PRICES.decode()
    assert legacy.read_text() == "LEGACY_CACHE_SENTINEL"
    assert not (source_home / ".tokencat/usage.sqlite3").exists()

    def offline(*args, **kwargs):
        pytest.fail("A fresh snapshot should not trigger another download")
    monkeypatch.setattr(catalog, "urlopen", offline)
    for command in ([], ["dashboard"], ["pricing", "show"]):
        report = invoke_json(*command, *WINDOW, "--provider", "claude")
        pricing = report["summary"]["pricing"]
        assert report["filters"]["providers"] == ["claude"]
        assert pricing["catalog"]["refreshed_at"] == refreshed["catalog"]["refreshed_at"]
        assert pricing["catalog"]["cache_path"] == str(path)
        assert pricing["coverage"]["priced_tokens"] == 1050
        assert pricing["coverage"]["estimated_cost"]["total_cost"] == pytest.approx(0.29)
    empty = invoke_json("pricing", "show", *WINDOW, "--provider", "opencode")
    assert empty["summary"]["pricing"]["coverage"]["total_tokens"] == 0


def test_refresh_reprices_ledger_history_even_after_source_removal(source_home, monkeypatch):
    before = invoke_json(*WINDOW)["summary"]["overview"]
    for source in source_home.glob(".claude/projects/example/*.jsonl"):
        source.unlink()
    download(monkeypatch)
    invoke_json("pricing", "refresh")
    after = invoke_json(*WINDOW)["summary"]["overview"]
    assert after["token_totals"] == before["token_totals"]
    assert after["estimated_cost"] != before["estimated_cost"]
    assert after["estimated_cost"]["total_cost"] == pytest.approx(0.29)


def test_pricing_show_displays_coverage_and_unknown_models(all_sources, monkeypatch):
    bundled = runner.invoke(app, ["pricing", "show", *WINDOW])
    assert bundled.exit_code == 0, bundled.output
    assert "Bundled" in bundled.output and "Retrieved at" in bundled.output
    download(monkeypatch)
    refreshed = runner.invoke(app, ["pricing", "refresh"])
    assert refreshed.exit_code == 0 and "Catalog models" in refreshed.output
    report = invoke_json("pricing", "show", *WINDOW, "--provider", "opencode")
    assert report["summary"]["pricing"]["unknown_models"] == ["gpt-5.4"]
    shown = runner.invoke(app, ["pricing", "show", *WINDOW, "--provider", "opencode"])
    assert shown.exit_code == 0, shown.output
    assert "No price record" in shown.output and "gpt-5.4" in shown.output
    assert "None" not in shown.output and "Fallback-priced" not in shown.output


@pytest.mark.parametrize("failure", ["offline", "invalid", "empty", "oversized", "partial", "replace"])
def test_failed_refresh_leaves_active_catalog_untouched(source_home, monkeypatch, failure):
    download(monkeypatch)
    invoke_json("pricing", "refresh")
    path = catalog.catalog_path(source_home)
    before = path.read_bytes()
    if failure == "offline":
        def offline(*args, **kwargs):
            raise OSError("offline")
        monkeypatch.setattr(catalog, "urlopen", offline)
    elif failure == "invalid":
        download(monkeypatch, b"{")
    elif failure == "empty":
        download(monkeypatch, b"{}")
    elif failure == "oversized":
        monkeypatch.setattr(catalog, "MAX_CATALOG_BYTES", len(PRICES) - 1)
    elif failure == "partial":
        download(monkeypatch, status=206)
    else:
        def fail_replace(self, target):
            raise OSError("Cannot replace")
        monkeypatch.setattr(Path, "replace", fail_replace)
    result = runner.invoke(app, ["pricing", "refresh", "--json"])
    assert result.exit_code == 1, result.output
    assert "Price refresh failed" in json.loads(result.stdout)["warnings"][0]
    assert path.read_bytes() == before
    assert {p.name for p in path.parent.iterdir()} == {path.name, "last_attempt"}


def test_corrupt_cache_fails_explicitly_and_can_be_repaired(source_home, monkeypatch):
    path = catalog.catalog_path(source_home)
    path.parent.mkdir(parents=True)
    path.write_text("invalid")
    result = runner.invoke(app, ["pricing", "show", *WINDOW])
    assert result.exit_code == 1 and "Invalid pricing catalog" in result.output
    assert invoke_json(*WINDOW, "--no-price")["summary"]["pricing"]["catalog"] is None
    download(monkeypatch)
    invoke_json("pricing", "refresh")
    assert invoke_json(*WINDOW)["summary"]["pricing"]["coverage"]["priced_tokens"] == 1050
