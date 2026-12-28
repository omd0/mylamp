#!/bin/bash
source ~/.espressif/tools/activate_idf_v6.1.1.sh >/dev/null || exit 1
cd "$(dirname "$0")/../old_framework" || exit 1

# ESP-IDF 6.1.1's CLI prints to stdout after MCP closes it. Run its server action directly.
PYTHONPATH="$IDF_PATH/tools${PYTHONPATH:+:$PYTHONPATH}" exec python -c '
from pathlib import Path
from idf_py_actions.mcp_ext import action_extensions

root = Path.cwd()
server = action_extensions({}, str(root))["actions"]["mcp-server"]
server["callback"]("mcp-server", None, {"build_dir": str(root / "build-device")})
'
