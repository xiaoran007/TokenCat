import io
import json
from pathlib import Path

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


def download(monkeypatch, content=PRICES, status=200):
    def fetch(url, *, timeout):
        assert url == load_native().LITELLM_SOURCE and timeout > 0
        response = io.BytesIO(content)
        response.status = status
        return response
    monkeypatch.setattr(catalog, "urlopen", fetch)


def invoke_json(*args):
    result = runner.invoke(app, [*args, "--json"])
    assert result.exit_code == 0, result.output
    return json.loads(result.stdout)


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
        pytest.fail("Only an explicit refresh may download prices")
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
    assert list(path.parent.iterdir()) == [path]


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
