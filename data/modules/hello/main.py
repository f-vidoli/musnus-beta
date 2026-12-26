#!/usr/bin/env python3
import musns

@musns.function
def greet(who: str = "world"):
    return {"reply": f"Hello {who}"}

@musns.function
def lamp_state():
    # Puppets are manifest-only; pass the puppet name explicitly.
    return {"lamp": musns.get_state("lamp")}

musns.run()
