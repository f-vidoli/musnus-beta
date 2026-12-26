"""muSnuS SDK for Python input modules.

The server starts one module process per call, sends one JSON request on stdin,
and reads one JSON response from stdout:

    {"id": 1, "function": "greet", "args": {"who": "Ana"}}

This module wraps the small set of muSnuS API calls used by modules: publishing
events, reading/writing variables and puppet state, calling other modules, and
building abstract or output-dependent results. It uses only the standard library.

Environment (set by the server):
    MUSNS_API_URL      base URL of the server (default http://127.0.0.1:8787)
    MUSNS_API_KEY          bearer token for this module
    MUSNS_MODULE_NAME      module name (used by get_state/set_state default)

Only stdout is used for the final response. Logs and stray prints should go to
stderr; `run()` redirects the handler's stdout to stderr for that reason.
"""

from __future__ import annotations

import contextlib
import html
import inspect
import json
import os
import sys
import traceback
import urllib.error
import urllib.parse
import urllib.request

_functions = {}
_base_url = os.environ.get("MUSNS_API_URL", "http://127.0.0.1:8787").rstrip("/")
_api_key = os.environ.get("MUSNS_API_KEY", "")
_module_name = os.environ.get("MUSNS_MODULE_NAME", "module")
_timeout = 10.0


class Error(RuntimeError):
    """The muSnuS API returned an error (or the request failed)."""


def function(handler):
    """Register a function by its name. Use it as a bare decorator."""
    _functions[handler.__name__] = handler
    return handler


def _request(method: str, path: str, body=None):
    data = None if body is None else json.dumps(body).encode("utf-8")
    request = urllib.request.Request(_base_url + path, data=data, method=method)
    request.add_header("Authorization", "Bearer " + _api_key)
    if data is not None:
        request.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(request, timeout=_timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        raw = error.read().decode("utf-8", "replace")
        try:
            payload = json.loads(raw)
        except Exception:
            payload = {"ok": False, "error": raw or str(error)}
        if not payload.get("ok"):
            raise Error(payload.get("error") or f"HTTP {error.code}")
        return payload
    except urllib.error.URLError as error:
        raise Error(str(error)) from error
    except json.JSONDecodeError as error:
        raise Error(f"invalid JSON from server: {error}") from error
    if not payload.get("ok"):
        raise Error(payload.get("error") or "muSnuS API error")
    return payload


def _path(name: str) -> str:
    return urllib.parse.quote(name, safe="")


def publish(title: str, body: str, format: str = "markdown", replace: bool = True):
    """Publish an event to this module's board and the feed.

    Markdown appends/replaces the last section; HTML replaces the page and only
    works with replace=True. Returns the API response.
    """
    return _request(
        "POST",
        f"/api/modules/{_path(_module_name)}/events",
        {"title": title, "body": body, "format": format, "replace": replace},
    )


def get_var(name: str) -> str:
    """Read a variable's string value."""
    payload = _request("GET", f"/api/variables/{_path(name)}")
    variable = payload.get("variable", payload)
    return variable.get("value", "")


def set_var(name: str, value) -> dict:
    """Create/update a variable (values are stored as strings). Returns the variable."""
    payload = _request(
        "POST", "/api/variables", {"name": name, "value": str(value)}
    )
    return payload.get("variable", payload)


def get_state(puppet: str | None = None) -> dict:
    """Read a puppet's state. Pass the puppet name, or omit it for this module."""
    name = puppet or _module_name
    payload = _request("GET", f"/api/puppets/{_path(name)}")
    return payload.get("state", {})


def set_state(obj, puppet: str | None = None) -> dict:
    """Replace a puppet's state. Pass the puppet name, or omit it for this module."""
    name = puppet or _module_name
    payload = _request("PUT", f"/api/puppets/{_path(name)}", {"state": obj})
    return payload.get("state", obj)


def call(module: str, function: str, args: dict | None = None) -> dict:
    """Call another module's function and return the full server response
    ({"ok": ..., "data": ..., "output": ...})."""
    return _request(
        "POST",
        f"/api/modules/{_path(module)}/call",
        {"function": function, "args": args or {}},
    )


def abstract(title: str, body: str, actions=None) -> dict:
    """Build an abstract output. Actions are {"label", "function", "args"}."""
    return {
        "output": {
            "mode": "abstract",
            "abstract": {
                "kind": "note",
                "title": title,
                "body": body,
                "actions": actions or [],
            },
        }
    }


def per_output(site=None, telegram=None) -> dict:
    """Build an output-dependent result with per-frontend payloads."""
    outputs = {}
    if site is not None:
        outputs["site"] = site
    if telegram is not None:
        outputs["telegram"] = telegram
    return {"output": {"mode": "output-dependent", "outputs": outputs}}


def escape(text) -> str:
    """Escape text for HTML output."""
    return html.escape(str(text), quote=True)


def _convert(value, annotation):
    if annotation in (str, "str"):
        if not isinstance(value, str):
            raise ValueError(f"argument must be a string, got {type(value).__name__}")
        return value
    if annotation in (int, "int"):
        if isinstance(value, bool):
            raise ValueError("argument must be an integer, got a boolean")
        if isinstance(value, int):
            return value
        if isinstance(value, float):
            if value.is_integer():
                return int(value)
            raise ValueError("argument must be an integer")
        if isinstance(value, str):
            try:
                return int(value.strip())
            except ValueError as error:
                raise ValueError("argument must be an integer") from error
        raise ValueError(f"argument must be an integer, got {type(value).__name__}")
    if annotation in (float, "float"):
        if isinstance(value, bool):
            raise ValueError("argument must be a number, got a boolean")
        if isinstance(value, (int, float)):
            return float(value)
        if isinstance(value, str):
            try:
                return float(value.strip())
            except ValueError as error:
                raise ValueError("argument must be a number") from error
        raise ValueError(f"argument must be a number, got {type(value).__name__}")
    if annotation in (bool, "bool"):
        if isinstance(value, bool):
            return value
        if isinstance(value, str):
            lowered = value.strip().lower()
            if lowered == "true":
                return True
            if lowered == "false":
                return False
        raise ValueError("argument must be a boolean (true/false)")
    # No usable annotation: pass the JSON value through.
    return value


def _bind(handler, args: dict):
    signature = inspect.signature(handler)
    accepts_kwargs = any(
        parameter.kind is inspect.Parameter.VAR_KEYWORD
        for parameter in signature.parameters.values()
    )
    bound = {}
    for name, parameter in signature.parameters.items():
        if parameter.kind in (
            inspect.Parameter.VAR_POSITIONAL,
            inspect.Parameter.VAR_KEYWORD,
        ):
            continue
        if name in args:
            value = args[name]
        elif parameter.default is not inspect.Parameter.empty:
            value = parameter.default
        else:
            raise ValueError(f"missing argument '{name}'")
        bound[name] = _convert(value, parameter.annotation)
    if accepts_kwargs:
        for name, value in args.items():
            if name not in signature.parameters:
                bound[name] = value
    return bound


def run() -> None:
    """Read one request from stdin, run the handler, write one JSON line."""
    output = sys.stdout
    try:
        line = sys.stdin.readline()
        if not line:
            return
        request = json.loads(line)
        handler = _functions.get(request.get("function"))
        if handler is None:
            raise ValueError(f"unknown function '{request.get('function')}'")
        with contextlib.redirect_stdout(sys.stderr):
            data = handler(**_bind(handler, request.get("args") or {}))
        response = json.dumps({"ok": True, "data": data})
    except Exception as error:
        traceback.print_exc(file=sys.stderr)
        response = json.dumps({"ok": False, "error": str(error)})
    print(response, file=output, flush=True)