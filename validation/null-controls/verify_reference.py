#!/usr/bin/env python3
"""Auto-discovered CI wrapper running the Goal 6 Null-Control Gauntlet and Constant-Sensitivity Ledger check."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def main() -> int:
    subprocess.run([sys.executable, str(HERE / "run_null_controls.py")], check=True)
    subprocess.run(
        [sys.executable, str(HERE / "generate_sensitivity_ledger.py"), "--check"],
        check=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
