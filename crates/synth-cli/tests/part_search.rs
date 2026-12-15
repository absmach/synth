// SPDX-License-Identifier: Apache-2.0

//! `synth part search`: tokenized local search, LCSC-number search,
//! and the embedded-registry fallback when run outside a checkout.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn run(args: &[&str], cwd: Option<&std::path::Path>) -> (bool, String) {
    let mut command = registry_isolation::synth();
    // These tests never touch the network.
    command.env("SYNTH_PCBPARTS_DISABLED", "1");
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let output = command
        .args(args)
        .output()
        .expect("spawn synth part search");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    (output.status.success(), stdout)
}

#[test]
fn part_search_matches_every_word_and_lcsc_numbers() {
    let (ok, stdout) = run(
        &["part", "search", "stm32", "f103", "--json", "--limit", "5"],
        None,
    );
    assert!(ok, "search failed: {stdout}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("json output");
    let ids: Vec<&str> = doc["local_parts"]
        .as_array()
        .expect("local_parts")
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"stm32f103c8"), "multi-word search: {ids:?}");

    let (ok, stdout) = run(&["part", "search", "C8734", "--json"], None);
    assert!(ok, "lcsc search failed: {stdout}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("json output");
    assert_eq!(doc["local_parts"][0]["id"], "stm32f103c8", "{doc}");
}

#[test]
fn part_search_outside_a_checkout_uses_the_embedded_registry() {
    // The regression: run from a directory with no registry/parts
    // ancestor (the normal MCP/agent-harness case) — search used to
    // fail outright instead of falling back to the embedded seed.
    // A temp dir outside the checkout: no ancestor holds registry/parts,
    // and the isolation env points the installed-seed fallback at an
    // empty dir, so only the embedded seed can answer.
    let dir = std::env::temp_dir().join(format!(
        "synth_part_search_elsewhere_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let (ok, stdout) = run(
        &["part", "search", "--kind", "mcu", "--json", "--limit", "3"],
        Some(&dir),
    );
    assert!(ok, "embedded fallback search failed: {stdout}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("json output");
    let parts = doc["local_parts"].as_array().expect("local_parts");
    assert_eq!(parts.len(), 3, "{doc}");
    assert!(parts.iter().all(|p| p["kind"] == "mcu"), "{doc}");
}

#[test]
fn part_search_empty_query_never_reaches_the_web_sources() {
    // `--web` with no words lists local parts by kind. pcbparts
    // answers an empty `jlc_search` with an arbitrary catalogue page,
    // so the CLI must not call it (or the direct search) at all: point
    // pcbparts at an unreachable endpoint and require no `errors`.
    let mut command = registry_isolation::synth();
    command.env_remove("SYNTH_PCBPARTS_DISABLED");
    command.env("SYNTH_PCBPARTS_MCP_URL", "http://127.0.0.1:9/mcp");
    let output = command
        .args([
            "part", "search", "--kind", "mcu", "--web", "--json", "--limit", "2",
        ])
        .output()
        .expect("spawn synth part search");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(output.status.success(), "search failed: {stdout}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).expect("json output");
    assert!(doc.get("errors").is_none(), "web sources ran: {doc}");
    assert_eq!(doc["web_parts"].as_array().unwrap().len(), 0, "{doc}");
    let parts = doc["local_parts"].as_array().expect("local_parts");
    assert_eq!(parts.len(), 2, "{doc}");
    assert!(parts.iter().all(|p| p["kind"] == "mcu"), "{doc}");
}

#[test]
fn part_search_human_output_is_one_line_per_part() {
    let (ok, stdout) = run(&["part", "search", "esp32", "--limit", "2"], None);
    assert!(ok, "search failed: {stdout}");
    assert!(stdout.contains("esp32"), "{stdout}");
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
}
