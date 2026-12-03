"""Run gen.py on Windows with rsvg-convert from WSL.

    python tools/icons/render-wsl.py NAME...

gen.py calls `rsvg-convert` by name; on Windows that program is only in
WSL, so this runs gen.py with each call sent through `wsl` and the file
paths translated (D:\\x -> /mnt/d/x). Everything else (Pillow) runs natively.
"""
import os
import subprocess
import sys

real_run = subprocess.run


def wsl_path(p):
    p = os.path.abspath(p)
    return "/mnt/" + p[0].lower() + p[2:].replace("\\", "/")


def run(cmd, *a, **kw):
    if cmd and cmd[0] == "rsvg-convert":
        cmd = ["wsl", "rsvg-convert"] + [wsl_path(x) if os.path.isabs(x) else x for x in cmd[1:]]
    return real_run(cmd, *a, **kw)


subprocess.run = run
sys.path.insert(0, os.path.dirname(__file__))
import gen  # noqa: E402

gen.main()
