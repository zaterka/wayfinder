"""Run the bundled binary, replacing this process.

`os.execv` matters: wayfinder serves MCP over stdin and stdout, so the binary must
inherit this process's descriptors rather than talk through a pipe a parent owns.
"""

import os
import sys
from pathlib import Path

# Windows executables carry their extension, and `os.execv` needs the real file
# name: without `.exe` the lookup fails on a wheel that does ship the binary.
IS_WINDOWS = sys.platform == "win32"
BINARY_NAME = "wayfinder.exe" if IS_WINDOWS else "wayfinder"

# The fallback install command has to match the platform the user is on, or the
# error message sends a Windows shell to a bash script.
INSTALL_SCRIPTS = "https://raw.githubusercontent.com/zaterka/wayfinder/main/scripts"
INSTALL_HINT = (
    f'  powershell -c "Invoke-RestMethod {INSTALL_SCRIPTS}/install.ps1 | Invoke-Expression"'
    if IS_WINDOWS
    else f"  curl -fsSL {INSTALL_SCRIPTS}/install.sh | bash"
)


def binary_path() -> Path:
    """Path to the binary shipped inside this wheel."""
    return Path(__file__).resolve().parent / "bin" / BINARY_NAME


def main() -> None:
    """Replace the current process with wayfinder."""
    binary = binary_path()
    if not binary.is_file():
        raise SystemExit(
            f"wayfinder: the binary is missing from this installation ({binary}).\n"
            "Reinstall the package, or install the released binary directly:\n"
            f"{INSTALL_HINT}"
        )
    try:
        os.execv(str(binary), [str(binary), *sys.argv[1:]])
    except OSError as error:  # pragma: no cover - exec only fails on a broken install
        raise SystemExit(f"wayfinder: cannot run {binary}: {error}") from error
