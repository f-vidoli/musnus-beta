#!/usr/bin/env python3
"""A tiny notes module using the muSnuS Python SDK and a variable."""

import json

import musns

STORE = "notes_store"


@musns.function
def add(title: str, body: str = ""):
    raw = musns.get_var(STORE) or "[]"
    notes = json.loads(raw) if raw else []
    notes.append({"title": title, "body": body})
    musns.set_var(STORE, json.dumps(notes))
    return {"count": len(notes)}


@musns.function
def list():
    raw = musns.get_var(STORE) or "[]"
    return {"notes": json.loads(raw) if raw else []}


musns.run()