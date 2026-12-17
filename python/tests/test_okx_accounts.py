"""Account selection and live consent are checked without contacting OKX."""
import json
from copy import deepcopy

import pytest

from btcquant.api import ApiError
from btcquant.paper import PaperBroker
from btcquant.paper_events import verify_complete_snapshot
from test_okx_demo import snapshot


@pytest.mark.parametrize("execution", ["okx_demo", "okx_live"])
def test_selected_account_is_bound_and_wrong_account_is_stopped(monkeypatch, execution):
    state = snapshot()
    binding = "11111111111111111111111111111111"
    state["config"].update(execution=execution, profile_id=binding, live_confirmed=execution == "okx_live")
    state["exchange"].update(source=execution, profile_id=binding)
    calls = []

    class Response:
        def __enter__(self): return self
        def __exit__(self, *args): pass
        def read(self): return json.dumps(state).encode()

    class Opener:
        def open(self, request, timeout):
            calls.append(request)
            return Response()

    monkeypatch.setattr("urllib.request.build_opener", lambda *args: Opener())
    monkeypatch.setattr(PaperBroker, "_request", lambda *args: deepcopy(state))
    monkeypatch.setenv("BTCQUANT_EXECUTION", execution)
    monkeypatch.setenv("BTCQUANT_OKX_PROFILE", binding)
    monkeypatch.setenv("BTCQUANT_LIVE_CONFIRMED", "1" if execution == "okx_live" else "0")
    PaperBroker.create("BTC-USDT-SWAP")
    payload = json.loads(calls[0].data)
    assert payload["profile_id"] == binding
    assert payload["execution"] == execution
    assert not any(k in payload for k in ("key", "secret", "passphrase"))
    verify_complete_snapshot(state)
    state["exchange"]["profile_id"] = "22222222222222222222222222222222"
    with pytest.raises(RuntimeError, match="账户标识"):
        verify_complete_snapshot(state)
    with pytest.raises(ApiError, match="执行环境不匹配"):
        PaperBroker.create("BTC-USDT-SWAP")
    assert calls[-1].full_url.endswith("/stop")


@pytest.mark.parametrize("profile,confirmed", [(None, False), (None, True), ("11111111111111111111111111111111", False)])
def test_live_selection_without_consent_or_binding_never_opens_http(monkeypatch, profile, confirmed):
    monkeypatch.delenv("BTCQUANT_OKX_PROFILE", raising=False)
    monkeypatch.delenv("BTCQUANT_LIVE_CONFIRMED", raising=False)
    class Opener:
        def open(self, *args, **kwargs):
            pytest.fail("Unconfirmed live launch must not issue an HTTP request")
    monkeypatch.setattr("urllib.request.build_opener", lambda *args: Opener())
    with pytest.raises(ApiError, match="真实资金"):
        PaperBroker.create(execution="okx_live", profile_id=profile, live_confirmed=confirmed)
