"""Names and fixed locations of system tools, shared by the identity scripts.

They import this module from their own folder, so `python3 -I` cannot run them.
"""

import os
from pathlib import Path
import shutil


WINDOWS = os.name == "nt"


def tool_name(tool):
    return tool + ".exe" if WINDOWS else tool


def system_git():
    if not WINDOWS:
        return shutil.which("git", path="/usr/bin:/bin")
    # The hosted image installs Git for Windows here. Do not search
    # the current directory, PATHEXT, or the caller's PATH.
    git = Path(r"C:\Program Files\Git\cmd\git.exe")
    if not git.is_file() or git.resolve(strict=True) != git:
        return None
    return str(git)


def windows_environment(home, *directories):
    """What a child process needs on Windows, without the caller's values.
    `directories` come first in its PATH."""
    return {
        "PATH": ";".join([*directories, r"C:\Windows\System32", r"C:\Windows"]),
        "SYSTEMROOT": r"C:\Windows",
        "WINDIR": r"C:\Windows",
        "USERPROFILE": str(home),
    }
