"""Manage the CLI's opt-in LiteLLM snapshot. Rust validates and prices it."""
from __future__ import annotations

import json
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.request import urlopen

from tokencat.core.models import PricingCatalog
from tokencat.core.time import local_now
from tokencat.engine import load_native

MAX_CATALOG_BYTES = 30 * 1024 * 1024


def catalog_path(home: Path) -> Path:
    return home / ".tokencat/pricing/litellm.json"


def refresh_catalog() -> PricingCatalog:
    native = load_native()
    source = native.LITELLM_SOURCE
    with urlopen(source, timeout=30) as response:
        if response.status != 200:
            raise ValueError(f"Price update returned HTTP {response.status}")
        raw = response.read(MAX_CATALOG_BYTES + 1)
    if len(raw) > MAX_CATALOG_BYTES:
        raise ValueError("Downloaded price catalog is too large")

    now = local_now()
    # Preserve the original numeric literals inside the native cache envelope.
    snapshot = json.dumps({"tokencat_litellm_cache": 1, "retrieved_at": now.isoformat(),
                           "catalog": raw.decode("utf-8")}, ensure_ascii=False)
    count = native.validate_catalog(snapshot, now.isoformat())
    path = catalog_path(Path.home())
    path.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=path.parent) as directory:
        temporary = Path(directory) / path.name
        temporary.write_text(snapshot, encoding="utf-8")
        temporary.replace(path)
    return PricingCatalog(source=source, source_url=source, loaded_at=now, refreshed_at=now.isoformat(),
                          cache_path=path, entries=None, native_model_count=count)
