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


REPO_ROOT = Path(__file__).resolve().parents[1]


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def registry_sha256(registry: Path) -> str:
    """Hash a Tier-2 tree by relative path and content, independent of mtimes."""
    digest = hashlib.sha256()
    for path in sorted(item for item in registry.rglob("*") if item.is_file()):
        relative = path.relative_to(registry).as_posix().encode()
        digest.update(len(relative).to_bytes(8, "big"))
        digest.update(relative)
        data = path.read_bytes()
        digest.update(len(data).to_bytes(8, "big"))
        digest.update(data)
    return digest.hexdigest()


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
        "no_connects": [
            f"{endpoint['refdes']}.{endpoint['pin']}"
            for endpoint in ir.get("no_connects", [])
        ],
    }


def topology_signature(ir: dict) -> dict:
    components = ir["components"]
    return {
        "components": sorted(
            (item["refdes"], item["kind"], item["part"]["id"])
            for item in components
        ),
        "nets": sorted(
            (
                net["name"],
                sorted(
                    (
                        components[endpoint["component"]]["refdes"],
                        components[endpoint["component"]]["part"]["pins"][endpoint["pin"]]["name"],
                    )
                    for endpoint in net["endpoints"]
                ),
            )
            for net in ir["nets"]
            if len(net["endpoints"]) > 1
        ),
        "no_connects": sorted(
            (item["refdes"], item["pin"]) for item in ir.get("no_connects", [])
        ),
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
    parser.add_argument("--registry", type=Path, help="Tier-1 registry; defaults to this checkout")
    parser.add_argument(
        "--user-registry",
        type=Path,
        help="optional Tier-2 directory containing externally researched platform profiles",
    )
    args = parser.parse_args()

    design = args.design.resolve()
    prompt = args.prompt.read_text()
    registry = (args.registry or REPO_ROOT / "registry" / "parts").resolve()
    if not registry.is_dir():
        raise SystemExit(f"Tier-1 registry is not a directory: {registry}")
    if args.user_registry is not None and not args.user_registry.is_dir():
        raise SystemExit(f"Tier-2 user registry is not a directory: {args.user_registry}")
    registry_args = ["--registry", str(registry)]
    if args.user_registry is not None:
        registry_args.extend(["--user-registry", str(args.user_registry.resolve())])
    ir_run = subprocess.run(
        [str(args.synth), "dump-ir", str(design), *registry_args, "--jobs", "2", "--quiet"],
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
        mcp_arguments = {
            "prompt": prompt,
            "spec": spec,
            "dry_run": True,
            "registry_path": str(registry),
        }
        if args.user_registry is not None:
            mcp_arguments["user_registry"] = str(args.user_registry.resolve())
        result = rpc(
            process,
            2,
            "tools/call",
            {
                "name": "synth_synthesize",
                "arguments": mcp_arguments,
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
    generated_path = args.out / f"{args.name}.synth"
    generated_path.write_bytes(generated)
    generated_ir_run = subprocess.run(
        [
            str(args.synth),
            "dump-ir",
            str(generated_path),
            *registry_args,
            "--jobs",
            "2",
            "--quiet",
        ],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if generated_ir_run.returncode:
        raise SystemExit(
            f"generated source failed to lower ({generated_ir_run.returncode}): "
            f"{generated_ir_run.stderr[-4000:]}"
        )
    generated_ir = json.loads(generated_ir_run.stdout)
    validation_run = subprocess.run(
        [
            str(args.synth),
            "validate",
            str(generated_path),
            *registry_args,
            "--format",
            "json",
            "--jobs",
            "2",
        ],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )
    if validation_run.returncode not in (0, 1):
        raise SystemExit(
            f"independent validation failed to run ({validation_run.returncode}): "
            f"{validation_run.stderr[-4000:]}"
        )
    compiler_validation = json.loads(validation_run.stdout)
    compiler_diagnostics = compiler_validation.get("diagnostics", [])
    error_count = sum(item.get("severity") == "error" for item in compiler_diagnostics)
    if validation_run.returncode != 0 or error_count:
        raise SystemExit(
            "independent validation found errors: "
            + json.dumps(
                [item for item in compiler_diagnostics if item.get("severity") == "error"],
                indent=2,
            )[:8000]
        )
    input_topology = topology_signature(ir)
    generated_topology = topology_signature(generated_ir)
    if generated_topology != input_topology:
        raise SystemExit(
            "MCP generation changed the reference component/pin graph: "
            + json.dumps(
                {
                    "input": input_topology,
                    "generated": generated_topology,
                },
                indent=2,
            )[:8000]
        )
    revision_run = subprocess.run(
        ["git", "rev-parse", "HEAD"], capture_output=True, text=True, timeout=10, check=True
    )
    dirty_run = subprocess.run(
        ["git", "status", "--porcelain"], capture_output=True, text=True, timeout=10, check=True
    )
    version_run = subprocess.run(
        [str(args.synth), "--version"], capture_output=True, text=True, timeout=10, check=True
    )
    evidence = {
        "schema_version": "synth.prompt-qualification.v1",
        "git_revision": revision_run.stdout.strip(),
        "git_worktree_dirty": bool(dirty_run.stdout.strip()),
        "synth_version": version_run.stdout.strip(),
        "design": str(design),
        "design_sha256": sha256(design.read_bytes()),
        "registry": {"path": str(registry), "sha256": registry_sha256(registry)},
        "prompt": str(args.prompt.resolve()),
        "prompt_sha256": sha256(prompt.encode()),
        "user_registry": (
            {
                "path": str(args.user_registry.resolve()),
                "sha256": registry_sha256(args.user_registry),
            }
            if args.user_registry is not None
            else None
        ),
        "generated_source": f"{args.name}.synth",
        "generated_source_sha256": sha256(generated),
        "generated_topology_sha256": sha256(
            json.dumps(generated_topology, sort_keys=True, separators=(",", ":")).encode()
        ),
        "topology_equal": True,
        "components": len(ir["components"]),
        "nets": len(ir["nets"]),
        "connections": len(spec["connections"]),
        "no_connects": len(spec["no_connects"]),
        "mcp_tool": "synth_synthesize",
        "dry_run": True,
        "validation": synthesis["validation"],
        "independent_validation": {
            "command": "synth validate <generated-source> --format json --jobs 2",
            "exit_code": validation_run.returncode,
            "valid": error_count == 0,
            "errors": error_count,
            "warnings": sum(item.get("severity") == "warning" for item in compiler_diagnostics),
            "info": sum(item.get("severity") == "info" for item in compiler_diagnostics),
            "diagnostics": compiler_diagnostics,
        },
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
