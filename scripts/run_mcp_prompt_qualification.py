#!/usr/bin/env python3
"""Regenerate and compile a complex reference brief through the real MCP stdio API.

The design IR is converted to the structured spec expected from an agent after
reading the paired prompt. This isolates the MCP generation/compile path from
LLM variance while retaining the original prompt and real registry part IDs.
It is a structural qualification step; it deliberately does not assert that
MCP-generated source preserves layout constraints or that a route is clean.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import select
import subprocess
import sys
from pathlib import Path


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def structured_spec(ir: dict, name: str) -> dict:
    components = ir["components"]
    spec_components = []
    for component in components:
        item = {
            "refdes": component["refdes"],
            "kind": component["kind"],
            "part_id": component["part"]["id"],
        }
        if component.get("value"):
            item["value"] = component["value"]
        spec_components.append(item)

    connections = []
    for net in ir["nets"]:
        endpoints = [
            f"{components[endpoint['component']]['refdes']}."
            f"{components[endpoint['component']]['part']['pins'][endpoint['pin']]['name']}"
            for endpoint in net["endpoints"]
        ]
        if len(endpoints) > 1:
            connections.extend(
                {"from": endpoints[0], "to": endpoint, "net": net["name"]}
                for endpoint in endpoints[1:]
            )

    return {
        "name": name,
        "layers": ir["layers"],
        "manufacturer": ir.get("manufacturer") or "jlcpcb",
        "components": spec_components,
        "connections": connections,
    }


def rpc(process: subprocess.Popen[str], request_id: int, method: str, params: dict) -> dict:
    assert process.stdin is not None and process.stdout is not None
    process.stdin.write(
        json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
        + "\n"
    )
    process.stdin.flush()
    ready, _, _ = select.select([process.stdout], [], [], 180)
    if not ready:
        raise TimeoutError(f"MCP {method} response exceeded 180 seconds")
    line = process.stdout.readline()
    if not line:
        stderr = process.stderr.read() if process.stderr else ""
        raise RuntimeError(f"MCP server exited before replying: {stderr[-4000:]}")
    response = json.loads(line)
    if response.get("error"):
        raise RuntimeError(f"MCP {method} failed: {response['error']}")
    return response["result"]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built synth CLI binary")
    parser.add_argument("--design", type=Path, required=True, help="reference .synth source")
    parser.add_argument("--prompt", type=Path, required=True, help="paired human-readable prompt")
    parser.add_argument("--out", type=Path, required=True, help="evidence output directory")
    parser.add_argument("--name", default="complex_prompt_qualification")
    args = parser.parse_args()

    design = args.design.resolve()
    prompt = args.prompt.read_text()
    ir_run = subprocess.run(
        [str(args.synth), "dump-ir", str(design), "--quiet"],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if ir_run.returncode:
        raise SystemExit(f"dump-ir failed ({ir_run.returncode}): {ir_run.stderr[-4000:]}")
    ir = json.loads(ir_run.stdout)
    spec = structured_spec(ir, args.name)

    env = dict(os.environ)
    env["RAYON_NUM_THREADS"] = "2"
    process = subprocess.Popen(
        [str(args.synth), "mcp", "--stdio", "--quiet", "--jobs", "2"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        rpc(
            process,
            1,
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "qualification-suite", "version": "1"},
            },
        )
        result = rpc(
            process,
            2,
            "tools/call",
            {
                "name": "synth_synthesize",
                "arguments": {"prompt": prompt, "spec": spec, "dry_run": True},
            },
        )
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()

    content = result.get("content", [])
    response_text = next((entry["text"] for entry in content if entry.get("type") == "text"), "")
    synthesis = json.loads(response_text)
    if not synthesis.get("synthesized") or not synthesis.get("validation", {}).get("valid"):
        raise SystemExit(json.dumps(synthesis.get("validation", synthesis), indent=2))

    generated = synthesis["source"].encode()
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / f"{args.name}.synth").write_bytes(generated)
    evidence = {
        "schema_version": "synth.prompt-qualification.v1",
        "design": str(design),
        "design_sha256": sha256(design.read_bytes()),
        "prompt": str(args.prompt.resolve()),
        "prompt_sha256": sha256(prompt.encode()),
        "generated_source": f"{args.name}.synth",
        "generated_source_sha256": sha256(generated),
        "components": len(ir["components"]),
        "nets": len(ir["nets"]),
        "connections": len(spec["connections"]),
        "mcp_tool": "synth_synthesize",
        "dry_run": True,
        "validation": synthesis["validation"],
        "scope": "MCP generation and structural compile only; no routing, DRC, fab, or hardware claim",
    }
    (args.out / "evidence.json").write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
    print(
        f"MCP prompt qualification passed: {evidence['components']} components, "
        f"{evidence['nets']} nets; source {evidence['generated_source_sha256']}"
    )
    print(f"evidence: {args.out / 'evidence.json'}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (
        OSError,
        json.JSONDecodeError,
        RuntimeError,
        TimeoutError,
        subprocess.TimeoutExpired,
    ) as error:
        raise SystemExit(str(error)) from error
