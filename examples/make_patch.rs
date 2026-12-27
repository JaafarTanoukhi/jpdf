//! Build a binary update patch between two released `jpdf.exe` builds.
//!
//! ```text
//! cargo run --release --example make_patch -- ^
//!   old\jpdf.exe new\jpdf.exe v1.0.1 v1.0.2 dist\jpdf-patch-v1.0.1-to-v1.0.2.bin
//! ```

use jpdf::patch;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 5 {
        eprintln!(
            "usage: make_patch <old.exe> <new.exe> <source-version> <target-version> <out.bin>"
        );
        return ExitCode::from(2);
    }
    let old = match std::fs::read(&args[0]) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("couldn't read {}: {error}", args[0]);
            return ExitCode::FAILURE;
        }
    };
    let new = match std::fs::read(&args[1]) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("couldn't read {}: {error}", args[1]);
            return ExitCode::FAILURE;
        }
    };
    let patch = match patch::create_patch(&old, &new, &args[2], &args[3]) {
        Ok(patch) => patch,
        Err(error) => {
            eprintln!("couldn't create patch: {error}");
            return ExitCode::FAILURE;
        }
    };
    match patch::apply_patch(&old, &patch) {
        Ok(applied) if applied == new => {}
        Ok(_) => {
            eprintln!("created patch did not reproduce the new executable");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("created patch failed verification: {error}");
            return ExitCode::FAILURE;
        }
    }
    if let Err(error) = std::fs::write(&args[4], &patch) {
        eprintln!("couldn't write {}: {error}", args[4]);
        return ExitCode::FAILURE;
    }
    println!(
        "Wrote {} ({} bytes, {:.1}% of {})",
        args[4],
        patch.len(),
        patch.len() as f64 / new.len().max(1) as f64 * 100.0,
        args[1]
    );
    ExitCode::SUCCESS
}
