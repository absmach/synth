// SPDX-License-Identifier: Apache-2.0

//! `synth routers setup`: provision every external routing engine into
//! the conventional install directory (`<data_dir>/synth`), so routing
//! works out of the box for every way the `synth` binary itself was
//! installed — prebuilt release binary, `cargo install`, or copied from
//! a build tree — none of which carry a checkout's `tools/` directory.
//!
//! This is the binary-resident twin of `scripts/setup-routing-engines.sh`:
//! same pinned revisions (see `crate::capability`), same conventional
//! locations the capability resolvers search, same prefer-the-existing-
//! install behaviour. The script remains the supported path inside a
//! checkout; this module is what makes the engines reachable when there
//! is no checkout. Everything is best-effort per step: a failed engine is
//! reported with its reason, never aborting the remaining installs, and
//! nothing here writes outside the conventional directory (plus the
//! per-checkout clones the script would make are deliberately *not*
//! touched — the conventional copies are the ones a foreign binary sees).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use sha2::Digest;

use crate::capability::{
    PINNED_FASTROUTE_VERSION, PINNED_FREEROUTING_JAR, PINNED_KRT_VERSION, PINNED_OXITRACE_COMMIT,
    PINNED_PCB_ROUTER_WHEEL, PINNED_TROUTING_VERSION, find_pcbnew_python, imports_pcbnew,
};
use crate::contract::RouterEngine;
use crate::tools::ToolPaths;

/// One provisioning step's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepReport {
    pub step: String,
    /// `installed`, `present`, `skipped` or `failed`.
    pub status: String,
    pub detail: String,
}

/// The whole provisioning run, for CLI printing and MCP reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupReport {
    pub data_dir: String,
    pub steps: Vec<StepReport>,
}

impl StepReport {
    fn ok(step: &str, status: &str, detail: impl Into<String>) -> Self {
        Self {
            step: step.to_string(),
            status: status.to_string(),
            detail: detail.into(),
        }
    }
    fn fail(step: &str, detail: impl Into<String>) -> Self {
        Self::ok(step, "failed", detail)
    }
}

/// The conventional install root every resolver searches:
/// `<data_dir>/synth`, honouring an explicit `data_dir` first and the
/// `XDG_DATA_HOME`/`HOME` fallback the rest of the tooling uses.
#[must_use]
pub fn install_root(tools: &ToolPaths) -> Option<PathBuf> {
    if let Some(data) = &tools.data_dir {
        return Some(data.join("synth"));
    }
    let xdg = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty());
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty());
    xdg.map(PathBuf::from)
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local").join("share")))
        .map(|d| d.join("synth"))
}

fn run(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        let tail: String = text
            .chars()
            .rev()
            .take(600)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        Err(format!(
            "{program} {} exited {}: {}",
            args.join(" "),
            output.status,
            tail.trim()
        ))
    }
}

fn is_zip(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| bytes.starts_with(b"PK"))
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    // The parent must exist before curl/wget opens the output file — on a
    // fresh install it does not, which failed the JAR download outright.
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let partial = dest.with_extension("partial");
    let fetched = if which("curl").is_some() {
        run(
            "curl",
            &[
                "-fL",
                "--retry",
                "3",
                "-o",
                &partial.display().to_string(),
                url,
            ],
            None,
        )
    } else if which("wget").is_some() {
        run("wget", &["-O", &partial.display().to_string(), url], None)
    } else {
        Err("need curl or wget to download".to_string())
    };
    fetched?;
    std::fs::rename(&partial, dest).map_err(|e| e.to_string())
}

/// Run git isolated from the user's global/system config. Provisioning
/// clones public HTTPS remotes; a user-level `url.insteadOf` rewrite to
/// SSH (a common dotfile) otherwise turns them into SSH clones that fail
/// without an agent, and credential helpers must never get a say either.
fn git(args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        let tail: String = text
            .chars()
            .rev()
            .take(600)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        Err(format!(
            "git {} exited {}: {}",
            args.join(" "),
            output.status,
            tail.trim()
        ))
    }
}

fn which(program: &str) -> Option<PathBuf> {
    crate::capability::which(program)
}

fn python_imports(python: &Path, modules: &str) -> bool {
    Command::new(python)
        .args(["-c", &format!("import {modules}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn venv_bin(dir: &Path, exe: &str) -> PathBuf {
    #[cfg(windows)]
    {
        dir.join("Scripts").join(format!("{exe}.exe"))
    }
    #[cfg(not(windows))]
    {
        dir.join("bin").join(exe)
    }
}

fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Materialize the embedded helper scripts into the conventional
/// directory (the same files `repo_tool` falls back to). Always run,
/// whatever engine subset was asked for: the copies are tiny and every
/// engine's adapter may reach for them.
fn install_helpers(tools: &ToolPaths, root: &Path) -> StepReport {
    let mut written = 0_usize;
    for (name, source) in crate::EMBEDDED_HELPERS {
        // Prefer the shared materializer (honours an explicit data_dir);
        // fall back to writing under the derived root when none is set.
        let done = crate::materialize_helper(tools, name).is_some()
            || (std::fs::create_dir_all(root).is_ok()
                && std::fs::write(root.join(name), source).is_ok());
        if done {
            written += 1;
        }
    }
    if written == crate::EMBEDDED_HELPERS.len() {
        StepReport::ok(
            "helpers",
            "present",
            format!(
                "{} helper script(s) in {}",
                crate::EMBEDDED_HELPERS.len(),
                root.display()
            ),
        )
    } else {
        StepReport::fail(
            "helpers",
            format!(
                "only {written} of {} helpers materialized",
                crate::EMBEDDED_HELPERS.len()
            ),
        )
    }
}

fn install_freerouting(tools: &ToolPaths, root: &Path) -> StepReport {
    let step = "freerouting";
    let jar = root.join("freerouting").join(PINNED_FREEROUTING_JAR);
    let java_note = match crate::freerouting::resolve_java(tools) {
        Some(java) => format!("java: {}", java.display()),
        None => "no Java runtime found (FreeRouting needs one on PATH)".to_string(),
    };
    if is_zip(&jar) {
        return StepReport::ok(step, "present", format!("{}; {java_note}", jar.display()));
    }
    let version = PINNED_FREEROUTING_JAR
        .strip_prefix("freerouting-")
        .and_then(|v| v.strip_suffix(".jar"))
        .unwrap_or("2.6.0");
    let url = format!(
        "https://github.com/freerouting/freerouting/releases/download/v{version}/{PINNED_FREEROUTING_JAR}"
    );
    match download(&url, &jar).and_then(|()| {
        if is_zip(&jar) {
            Ok(())
        } else {
            Err(format!(
                "{} is not a JAR (bad URL or truncated download?)",
                jar.display()
            ))
        }
    }) {
        Ok(()) => StepReport::ok(step, "installed", format!("{}; {java_note}", jar.display())),
        Err(e) => StepReport::fail(step, e),
    }
}

fn git_clone(url: &str, branch: Option<&str>, dir: &Path) -> Result<(), String> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let dir_string = dir.display().to_string();
    let mut args = vec!["clone", "--quiet", "--depth", "1"];
    if let Some(tag) = branch {
        args.extend(["--branch", tag]);
    }
    args.push(url);
    args.push(&dir_string);
    git(&args, None).map(|_| ())
}

fn git_describe(dir: &Path) -> String {
    git(
        &[
            "-C",
            &dir.display().to_string(),
            "describe",
            "--tags",
            "--exact-match",
        ],
        None,
    )
    .unwrap_or_default()
    .trim()
    .to_string()
}

fn ensure_checkout(step: &str, url: &str, pin: &str, dir: &Path) -> Result<String, StepReport> {
    if !dir.join(".git").exists() {
        return git_clone(url, Some(pin), dir)
            .map(|()| format!("cloned {pin} into {}", dir.display()))
            .map_err(|e| StepReport::fail(step, e));
    }
    if git_describe(dir) == pin {
        return Ok(format!("{} at {pin}", dir.display()));
    }
    let dirty = git(
        &["-C", &dir.display().to_string(), "status", "--porcelain"],
        None,
    )
    .is_ok_and(|s| !s.trim().is_empty());
    if dirty {
        return Err(StepReport::fail(
            step,
            format!(
                "checkout at {} has local changes; leaving it (wanted {pin})",
                dir.display()
            ),
        ));
    }
    let fetch = git(
        &[
            "-C",
            &dir.display().to_string(),
            "fetch",
            "--depth",
            "1",
            "origin",
            &format!("refs/tags/{pin}:refs/tags/{pin}"),
        ],
        None,
    );
    if fetch.is_err() {
        return Err(StepReport::fail(
            step,
            format!("could not fetch {pin} into {}", dir.display()),
        ));
    }
    git(
        &["-C", &dir.display().to_string(), "checkout", "--quiet", pin],
        None,
    )
    .map(|_| format!("moved {} to {pin}", dir.display()))
    .map_err(|e| StepReport::fail(step, e))
}

fn ensure_venv(
    step: &str,
    base_python: &Path,
    venv_dir: &Path,
    requirements: Option<&Path>,
) -> Result<PathBuf, StepReport> {
    let venv_python = venv_bin(venv_dir, "python");
    if venv_python.is_file() && imports_pcbnew(&venv_python) {
        return Ok(venv_python);
    }
    run(
        &base_python.display().to_string(),
        &[
            "-m",
            "venv",
            "--system-site-packages",
            &venv_dir.display().to_string(),
        ],
        None,
    )
    .map_err(|e| StepReport::fail(step, e))?;
    let _ = run(
        &venv_bin(venv_dir, "pip").display().to_string(),
        &["install", "--quiet", "--upgrade", "pip"],
        None,
    );
    if let Some(req) = requirements {
        run(
            &venv_bin(venv_dir, "pip").display().to_string(),
            &["install", "--quiet", "-r", &req.display().to_string()],
            None,
        )
        .map_err(|e| StepReport::fail(step, format!("pip install failed: {e}")))?;
    }
    Ok(venv_python)
}

const ROUTER_PY_DEPS: &str = "numpy, scipy, shapely, PIL";

fn install_krt(tools: &ToolPaths, root: &Path) -> StepReport {
    let step = "kicad-routing-tools";
    let dir = tools
        .krt_repo
        .clone()
        .filter(|p| p.join(".git").exists())
        .unwrap_or_else(|| root.join("kicad-routing-tools"));
    let note = match ensure_checkout(
        step,
        "https://github.com/drandyhaas/KiCadRoutingTools.git",
        PINNED_KRT_VERSION,
        &dir,
    ) {
        Ok(note) => note,
        Err(report) => return report,
    };
    let Some(mut python) = find_pcbnew_python(tools) else {
        return StepReport::fail(step, format!("{note}; no Python can import pcbnew"));
    };
    if !python_imports(&python, ROUTER_PY_DEPS) {
        match ensure_venv(
            step,
            &python,
            &dir.join(".venv"),
            Some(&dir.join("requirements.txt")),
        ) {
            Ok(venv_python) => python = venv_python,
            Err(report) => return report,
        }
    }
    let so = dir.join("rust_router").join("grid_router.so");
    if !so.is_file()
        && let Err(e) = run(
            &python.display().to_string(),
            &[&dir.join("build_router.py").display().to_string()],
            Some(&dir),
        )
    {
        return StepReport::fail(step, format!("{note}; build_router.py failed: {e}"));
    }
    StepReport::ok(
        step,
        "installed",
        format!("{note}; python {}", python.display()),
    )
}

fn install_trouting(tools: &ToolPaths, root: &Path) -> StepReport {
    let step = "trouting";
    let dir = tools
        .trouting_repo
        .clone()
        .filter(|p| p.join(".git").exists())
        .unwrap_or_else(|| root.join("trouting"));
    let note = match ensure_checkout(
        step,
        "https://github.com/TommyHolt/trouting.git",
        PINNED_TROUTING_VERSION,
        &dir,
    ) {
        Ok(note) => note,
        Err(report) => return report,
    };
    let Some(mut python) = find_pcbnew_python(tools) else {
        return StepReport::fail(step, format!("{note}; no Python can import pcbnew"));
    };
    let venv_python = venv_bin(&dir.join(".venv"), "python");
    if venv_python.is_file() && imports_pcbnew(&venv_python) {
        python = venv_python;
    }
    if !python_imports(&python, ROUTER_PY_DEPS) {
        match ensure_venv(
            step,
            &python,
            &dir.join(".venv"),
            Some(&dir.join("requirements.txt")),
        ) {
            Ok(v) => python = v,
            Err(report) => return report,
        }
    }
    StepReport::ok(
        step,
        "installed",
        format!("{note}; python {}", python.display()),
    )
}

fn fastroute_platform() -> Option<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "macos",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

fn install_fastroute(root: &Path) -> StepReport {
    let step = "fastroute";
    let bin = root.join("fastroute").join("fastroute");
    if bin.is_file() {
        let version = run(&bin.display().to_string(), &["--version"], None).unwrap_or_default();
        if version.contains(PINNED_FASTROUTE_VERSION) {
            return StepReport::ok(
                step,
                "present",
                format!("{} ({})", bin.display(), version.trim()),
            );
        }
    }
    let Some(platform) = fastroute_platform() else {
        return StepReport::fail(
            step,
            format!(
                "no prebuilt FastRoute for {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        );
    };
    let tarball = format!("fastroute-{PINNED_FASTROUTE_VERSION}-{platform}.tar.gz");
    let base = format!(
        "https://github.com/parisxmas/fastroute/releases/download/v{PINNED_FASTROUTE_VERSION}"
    );
    let tmp = std::env::temp_dir().join(format!("synth-setup-fastroute-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        return StepReport::fail(step, e.to_string());
    }
    let result = (|| -> Result<String, String> {
        download(&format!("{base}/{tarball}"), &tmp.join(&tarball))?;
        download(
            &format!("{base}/SHA256SUMS.txt"),
            &tmp.join("SHA256SUMS.txt"),
        )?;
        let sums =
            std::fs::read_to_string(tmp.join("SHA256SUMS.txt")).map_err(|e| e.to_string())?;
        let want = sums
            .lines()
            .find(|l| l.contains(&tarball))
            .and_then(|l| l.split_whitespace().next())
            .ok_or_else(|| format!("{tarball} is not listed in SHA256SUMS.txt"))?;
        let bytes = std::fs::read(tmp.join(&tarball)).map_err(|e| e.to_string())?;
        let mut have = String::new();
        for b in sha2::Sha256::digest(&bytes) {
            use std::fmt::Write as _;
            let _ = write!(have, "{b:02x}");
        }
        if have != want {
            return Err(format!(
                "checksum mismatch for {tarball} (expected {want}, got {have})"
            ));
        }
        run(
            "tar",
            &[
                "-xzf",
                &tmp.join(&tarball).display().to_string(),
                "-C",
                &tmp.display().to_string(),
            ],
            None,
        )?;
        let unpacked = tmp
            .join(format!("fastroute-{PINNED_FASTROUTE_VERSION}-{platform}"))
            .join("fastroute");
        if !unpacked.is_file() {
            return Err(format!("{tarball} has no fastroute binary where expected"));
        }
        if let Some(parent) = bin.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&unpacked, &bin).map_err(|e| e.to_string())?;
        make_executable(&bin);
        Ok(format!("{} (sha256 verified)", bin.display()))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(detail) => StepReport::ok(step, "installed", detail),
        Err(e) => StepReport::fail(step, e),
    }
}

fn install_oxitrace(root: &Path) -> StepReport {
    let step = "oxitrace";
    let src = root.join("oxitrace-src");
    let bin = root.join("oxitrace").join("oxt");
    let head = || {
        git(
            &["-C", &src.display().to_string(), "rev-parse", "HEAD"],
            None,
        )
        .unwrap_or_default()
        .trim()
        .to_string()
    };
    if head() == PINNED_OXITRACE_COMMIT
        && bin.is_file()
        && run(&bin.display().to_string(), &["--version"], None).is_ok()
    {
        return StepReport::ok(
            step,
            "present",
            format!("{} (commit {})", bin.display(), PINNED_OXITRACE_COMMIT),
        );
    }
    let result = (|| -> Result<String, String> {
        if !src.join(".git").exists() {
            git_clone("https://github.com/pleahmacaka/oxitrace.git", None, &src)?;
        }
        if head() != PINNED_OXITRACE_COMMIT {
            git(
                &[
                    "-C",
                    &src.display().to_string(),
                    "fetch",
                    "--depth",
                    "1",
                    "origin",
                    PINNED_OXITRACE_COMMIT,
                ],
                None,
            )?;
            git(
                &[
                    "-C",
                    &src.display().to_string(),
                    "checkout",
                    "--quiet",
                    PINNED_OXITRACE_COMMIT,
                ],
                None,
            )?;
        }
        run(
            "cargo",
            &["build", "--release", "-p", "oxitrace-cli"],
            Some(&src),
        )?;
        let built = src.join("target").join("release").join("oxt");
        if !built.is_file() {
            return Err("build produced no oxt binary where expected".to_string());
        }
        if let Some(parent) = bin.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&built, &bin).map_err(|e| e.to_string())?;
        make_executable(&bin);
        Ok(format!(
            "{} (commit {})",
            bin.display(),
            PINNED_OXITRACE_COMMIT
        ))
    })();
    match result {
        Ok(detail) => StepReport::ok(step, "installed", detail),
        Err(e) => StepReport::fail(step, e),
    }
}

fn install_pcb_router(tools: &ToolPaths, root: &Path) -> StepReport {
    let step = "pcb-router";
    let venv = root.join("pcb-router-venv");
    let bin = venv_bin(&venv, "pcb-router");
    if bin.is_file() {
        let version = run(&bin.display().to_string(), &["--version"], None).unwrap_or_default();
        if version.contains("pcb-router 0.1.0a1") {
            return StepReport::ok(
                step,
                "present",
                format!("{} ({})", bin.display(), version.trim()),
            );
        }
    }
    let Some(python) = find_pcbnew_python(tools) else {
        return StepReport::fail(step, "no Python can import pcbnew");
    };
    let venv_python = match ensure_venv(step, &python, &venv, None) {
        Ok(p) => p,
        Err(report) => return report,
    };
    let pip = venv_bin(&venv, "pip");
    match run(
        &pip.display().to_string(),
        &["install", "--quiet", PINNED_PCB_ROUTER_WHEEL],
        None,
    ) {
        Ok(_) => StepReport::ok(
            step,
            "installed",
            format!("{} (python {})", bin.display(), venv_python.display()),
        ),
        Err(e) => StepReport::fail(step, format!("pip install failed: {e}")),
    }
}

/// Provision every engine (or only `only`) into the conventional
/// directory. Idempotent: engines already present at their pinned
/// revision are reported `present` and left alone. Each step is
/// independent — one engine's failure is reported, not fatal.
#[must_use]
pub fn install_all(tools: &ToolPaths, only: Option<RouterEngine>) -> SetupReport {
    let root = install_root(tools);
    let Some(root) = root else {
        return SetupReport {
            data_dir: String::new(),
            steps: vec![StepReport::fail(
                "helpers",
                "no data directory (set XDG_DATA_HOME or HOME)",
            )],
        };
    };
    let mut steps = vec![install_helpers(tools, &root)];
    let wanted = |engine: RouterEngine| only.is_none_or(|o| o == engine);
    if wanted(RouterEngine::Freerouting) {
        steps.push(install_freerouting(tools, &root));
    }
    if wanted(RouterEngine::KiCadRoutingTools) {
        steps.push(install_krt(tools, &root));
    }
    if wanted(RouterEngine::Fastroute) {
        steps.push(install_fastroute(&root));
    }
    if wanted(RouterEngine::Oxitrace) {
        steps.push(install_oxitrace(&root));
    }
    if wanted(RouterEngine::Trouting) {
        steps.push(install_trouting(tools, &root));
    }
    if wanted(RouterEngine::PcbRouter) {
        steps.push(install_pcb_router(tools, &root));
    }
    SetupReport {
        data_dir: root.display().to_string(),
        steps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_helpers_materialize_into_the_conventional_dir() {
        let dir = std::env::temp_dir().join(format!("synth-setup-helpers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tools = ToolPaths {
            data_dir: Some(dir.clone()),
            ..Default::default()
        };
        for (name, source) in crate::EMBEDDED_HELPERS {
            let path = crate::materialize_helper(&tools, name).expect("materializes");
            assert_eq!(path, dir.join("synth").join(name));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), *source);
            // Idempotent: a second call leaves the same file in place.
            assert_eq!(crate::materialize_helper(&tools, name), Some(path));
        }
        // Unknown names never materialize, and no data dir means no-op.
        assert!(crate::materialize_helper(&tools, "no_such_helper.py").is_none());
        assert!(
            crate::materialize_helper(&ToolPaths::default(), "freeroute_autoroute.py").is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repo_tool_falls_back_to_the_embedded_helper() {
        let dir = std::env::temp_dir().join(format!("synth-setup-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tools = ToolPaths {
            tools_dir: Some(dir.join("empty")),
            data_dir: Some(dir.clone()),
            ..Default::default()
        };
        let found = crate::repo_tool(&tools, "freeroute_postprocess.py")
            .expect("embedded fallback resolves");
        // Under `cargo test` the checkout's own copy wins by design
        // (precedence: configured dir, checkout, conventional mirror);
        // outside a checkout the embedded materialization is the hit.
        // Either way the resolved file is the embedded content.
        assert!(found.is_file(), "{found:?}");
        assert_eq!(
            std::fs::read_to_string(&found).unwrap(),
            crate::embedded_helper("freeroute_postprocess.py").unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
