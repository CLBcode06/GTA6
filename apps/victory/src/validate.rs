//! `victory validate`: run the `dxil.dll` validator, and optionally the host
//! D3D12 pipeline the module would go into, over DXBC containers we emitted.
//! A host `E_INVALIDARG` can then be read as a message without the title.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use victory_shader::Container;
use victory_shader::emit::host::Host;
use victory_shader::emit::validator::Validator;

/// Reason -> (count, first file, full text from the first file).
type Reasons = BTreeMap<String, (usize, String, String)>;

fn note(reasons: &mut Reasons, text: &str, file: &Path) {
    let first = text
        .lines()
        .find(|l| l.to_ascii_lowercase().contains("error"))
        .or_else(|| text.lines().next())
        .unwrap_or("rejected")
        .trim()
        .to_owned();
    reasons
        .entry(first)
        .or_insert_with(|| (0, file.display().to_string(), text.to_owned()))
        .0 += 1;
}

fn report(what: &str, reasons: Reasons, verbose: bool) {
    let mut ranked: Vec<_> = reasons.into_iter().collect();
    ranked.sort_by_key(|(_, (n, _, _))| std::cmp::Reverse(*n));
    for (reason, (n, example, text)) in &ranked {
        println!("  {n:>5}  {what}: {reason}");
        println!("         e.g. {example}");
        if verbose {
            for line in text.lines().filter(|l| !l.trim().is_empty()).take(12) {
                println!("         {line}");
            }
        }
    }
}

pub fn run(paths: Vec<PathBuf>, list: bool, host: bool) -> Result<()> {
    let files = expand(&paths)?;
    anyhow::ensure!(!files.is_empty(), "no files found");
    let mut validator = Validator::load(Validator::default_path().as_deref())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let host = host
        .then(|| Host::new_debug(false).map_err(|e| anyhow::anyhow!("{e}")))
        .transpose()?;
    let (mut validated, mut rejected, mut skipped) = (0usize, 0usize, 0usize);
    let (mut made, mut refused) = (0usize, 0usize);
    let mut reasons = Reasons::new();
    let mut host_reasons = Reasons::new();
    for file in &files {
        // A capture folder also holds presented frames and the console
        // containers a failing shader was given: neither is a module.
        if matches!(
            file.extension().and_then(|e| e.to_str()),
            Some("png" | "bin")
        ) {
            skipped += 1;
            continue;
        }
        let bytes = match std::fs::read(file) {
            Ok(b) => b,
            Err(e) => {
                skipped += 1;
                println!("{}: {e}", file.display());
                continue;
            }
        };
        let container = match Container::parse(&bytes) {
            Ok(c) => c,
            Err(e) => {
                skipped += 1;
                println!("{}: not a DXBC container: {e}", file.display());
                continue;
            }
        };
        let _ = &container;
        // The validator signs the container in place; the host check sees
        // the bytes as they were dumped.
        match validator.validate(&mut bytes.clone()) {
            Ok(()) => {
                validated += 1;
                if list {
                    println!("{}  validated", file.display());
                }
            }
            Err(text) => {
                rejected += 1;
                if list {
                    println!("{}  {text}", file.display());
                }
                note(&mut reasons, &text, file);
            }
        }
        let Some(host) = &host else { continue };
        match host.check_compute(&bytes) {
            Ok(()) => {
                made += 1;
                if list {
                    println!("{}  host pipeline", file.display());
                }
            }
            Err(text) => {
                refused += 1;
                if list {
                    println!("{}  host refused: {text}", file.display());
                }
                note(&mut host_reasons, &text, file);
            }
        }
    }
    report("validator", reasons, !list);
    report("host", host_reasons, !list);
    println!(
        "{} files: {validated} validated, {rejected} rejected, {skipped} skipped",
        files.len()
    );
    if host.is_some() {
        println!("host compute pipelines: {made} made, {refused} refused");
    }
    // A gate for scripts: a module the validator rejects never reaches the
    // device, so no run can test it. Host refusals are not fatal: an NVIDIA
    // host refuses every wave64 module by design (see docs/architecture.md).
    anyhow::ensure!(
        rejected == 0,
        "{rejected} of {} modules rejected by the validator",
        files.len()
    );
    Ok(())
}

/// Every regular file under `paths`, in sorted order.
fn expand(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            for entry in walkdir::WalkDir::new(path).sort_by_file_name() {
                let entry = entry?;
                if entry.file_type().is_file() {
                    files.push(entry.into_path());
                }
            }
        } else {
            files.push(path.clone());
        }
    }
    Ok(files)
}
