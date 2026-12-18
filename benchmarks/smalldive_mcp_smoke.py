#!/usr/bin/env python3
"""Smoke-test smalldive over stdio MCP. No GUI permissions required."""
import json
import subprocess
import sys


def call(proc, msg):
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    line = proc.stdout.readline()
    return json.loads(line) if line else None


def main():
    bin_path = sys.argv[1] if len(sys.argv) > 1 else "smalldive"
    p = subprocess.Popen(
        [bin_path, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    try:
        r = call(p, {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params": {"protocolVersion": "2024-11-05"}})
        assert r["result"]["serverInfo"]["name"] == "smallSkydive", r
        r = call(p, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        names = {t["name"] for t in r["result"]["tools"]}
        assert {"observe", "act", "locate", "run_task", "stop", "status"} <= names, names
        r = call(p, {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                     "params": {"name": "status", "arguments": {}}})
        assert r["result"]["isError"] is False, r
        print("smalldive mcp smoke: OK")
    finally:
        p.stdin.close()
        p.terminate()


if __name__ == "__main__":
    main()
