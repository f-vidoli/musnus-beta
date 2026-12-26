#!/usr/bin/env python3
import musns

@musns.function
def reset():
    musns.set_var("count", "0")
    return {"count": "0"}

@musns.function
def increment():
    count = int(musns.get_var("count") or "0") + 1
    musns.set_var("count", str(count))
    return {"count": str(count)}

@musns.function
def get():
    return {"count": musns.get_var("count")}

musns.run()
