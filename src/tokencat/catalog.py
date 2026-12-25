"""Check the CLI's LiteLLM snapshot on demand. Rust validates and prices it."""
from __future__ import annotations

import fcntl
import json
from contextlib import contextmanager
from datetime import datetime, timedelta
from http.client import HTTPException
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import TextIO
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from tokencat.core.models import PricingCatalog
from tokencat.core.time import local_now
from tokencat.engine import load_native

MAX_CATALOG_BYTES = 30 * 1024 * 1024
CHECK_INTERVAL = timedelta(hours=24)
RETRY_INTERVAL = timedelta(minutes=10)


def catalog_path(home: Path) -> Path:
    return home / ".tokencat/pricing/litellm.json"


@contextmanager
def _locked_attempt(path: Path):
    # Keep the lock on a stable file, since the catalog itself is replaced atomically.
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.with_name("last_attempt").open("a+", encoding="utf-8") as attempt:
        fcntl.flock(attempt, fcntl.LOCK_EX)
        attempt.seek(0)
        yield attempt


def _recent(timestamp: str, now: datetime, interval: timedelta) -> bool:
    if not isinstance(timestamp, str):
        raise ValueError("Invalid price check timestamp")
    date = datetime.fromisoformat(timestamp.replace("Z", "+00:00"))
    if date.tzinfo is None:
        raise ValueError("Price check timestamp requires a time zone")
    return timedelta(0) <= now - date < interval


def refresh_if_due() -> tuple[str | None, str | None]:
    """Return the last successful check and any warning for this report."""
    path = catalog_path(Path.home())
    checked = None
    try:
        with _locked_attempt(path) as attempt:
            now = local_now()
            saved = {}
            if path.exists():
                saved = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(saved, dict) or saved.get("tokencat_litellm_cache") != 1:
                    raise ValueError("Invalid pricing catalog cache")
                timestamp = saved.get("checked_at", saved.get("retrieved_at"))
                if _recent(timestamp, now, CHECK_INTERVAL):
                    return timestamp, None
                checked = timestamp
            previous = attempt.read()
            if previous and _recent(previous, now, RETRY_INTERVAL):
                return checked, None
            catalog = _download(path, attempt, saved, timeout=5)
            return catalog.checked_at, None
    except (HTTPException, OSError, RuntimeError, ValueError) as exc:
        return checked, f"Automatic price refresh failed: {exc}"


def refresh_catalog() -> PricingCatalog:
    # An explicit download can repair even a malformed local snapshot.
    path = catalog_path(Path.home())
    with _locked_attempt(path) as attempt:
        return _download(path, attempt, {}, timeout=30)


def _download(path: Path, attempt: TextIO, saved: dict, *, timeout: int) -> PricingCatalog:
    native = load_native()
    source = native.LITELLM_SOURCE
    request = Request(source, headers={"Accept": "application/json"})
    etag = saved.get("etag")
    if etag:
        if not isinstance(etag, str):
            raise ValueError("Invalid price catalog ETag")
        request.add_header("If-None-Match", etag)
    attempt.truncate(0)
    attempt.write(local_now().isoformat())
    attempt.flush()
    try:
        response = urlopen(request, timeout=timeout)
    except HTTPError as exc:
        # urllib represents a successful conditional check as an HTTPError.
        if exc.code != 304:
            raise
        response = exc
    with response:
        if response.status == 304 and etag:
            envelope = saved
        elif response.status == 200:
            raw = response.read(MAX_CATALOG_BYTES + 1)
            if len(raw) > MAX_CATALOG_BYTES:
                raise ValueError("Downloaded price catalog is too large")
            # Preserve the original numeric literals inside the native cache envelope.
            envelope = {"tokencat_litellm_cache": 1, "catalog": raw.decode("utf-8")}
        else:
            raise ValueError(f"Price update returned HTTP {response.status}")
        envelope["etag"] = response.headers.get("ETag", envelope.get("etag"))

    now = local_now()
    envelope["checked_at"] = now.isoformat()
    envelope.setdefault("retrieved_at", envelope["checked_at"])
    snapshot = json.dumps(envelope, ensure_ascii=False)
    count = native.validate_catalog(snapshot, envelope["retrieved_at"])
    with TemporaryDirectory(dir=path.parent) as directory:
        temporary = Path(directory) / path.name
        temporary.write_text(snapshot, encoding="utf-8")
        temporary.replace(path)
    return PricingCatalog(source=source, source_url=source, loaded_at=now, refreshed_at=envelope["retrieved_at"],
                          checked_at=envelope["checked_at"], cache_path=path, entries=None, native_model_count=count)
