"""Run the executable configured in a DRJ plugin archive."""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import tomllib

with tempfile.TemporaryDirectory() as directory:
    shutil.unpack_archive(sys.argv[1], directory)
    plugin = pathlib.Path(directory) / "drj"
    with (plugin / "plugin.toml").open("rb") as file:
        manifest = tomllib.load(file)
    program = manifest["mcp_server"]["stdio"]["program"]
    assert program == ("drj.exe" if os.name == "nt" else "drj")
    assert (plugin / "LICENSE").is_file()
    request = {
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "package smoke test", "version": "1"}},
    }
    run = subprocess.run(
        [plugin / program], cwd=plugin, check=True, input=json.dumps(request) + "\n",
        capture_output=True, text=True, timeout=10,
    )
    assert json.loads(run.stdout)["result"]["serverInfo"]["name"] == "drj"
