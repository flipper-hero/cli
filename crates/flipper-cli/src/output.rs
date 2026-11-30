//! Output conventions: `--json` gives one machine-readable document on
//! stdout, plain mode gives human text; progress and diagnostics always go to
//! stderr. Exit codes: 0 ok, 1 operation failed, 3 device not found.

use serde_json::{json, Value};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_NO_DEVICE: i32 = 3;

/// Prints a command result.
pub fn emit(json: bool, value: Value, human: impl Into<String>) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "data": value }))
                .expect("result is valid json")
        );
    } else {
        print!("{}", human.into());
    }
}

/// Prints an error and returns the process exit code.
pub fn fail(json: bool, error: &anyhow::Error) -> i32 {
    let (code, stdout_line, stderr_line) = format_failure(json, error);
    if let Some(line) = stdout_line {
        println!("{line}");
    }
    if let Some(line) = stderr_line {
        eprintln!("{line}");
    }
    code
}

pub(crate) fn format_failure(
    json: bool,
    error: &anyhow::Error,
) -> (i32, Option<String>, Option<String>) {
    let not_found = error_chain_contains(error, "no flipper found")
        || error_chain_contains(error, "not found")
        || error_chain_contains(error, "notfound");
    if not_found {
        if json {
            return (
                EXIT_NO_DEVICE,
                Some(
                    serde_json::json!({ "ok": false, "error": error.to_string(), "kind": "not-found" })
                        .to_string(),
                ),
                None,
            );
        }
        return (EXIT_NO_DEVICE, None, Some(format!("error: {error:#}")));
    }
    if json {
        (
            EXIT_FAILED,
            Some(serde_json::json!({ "ok": false, "error": error.to_string() }).to_string()),
            None,
        )
    } else {
        (EXIT_FAILED, None, Some(format!("error: {error:#}")))
    }
}

fn error_chain_contains(error: &anyhow::Error, needle: &str) -> bool {
    let needle = needle.to_lowercase();
    error
        .chain()
        .any(|cause| cause.to_string().to_lowercase().contains(&needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_not_found_case_insensitively_and_prints_in_plain_mode() {
        let error = anyhow::anyhow!("device NotFound on bus");
        let (code, stdout, stderr) = format_failure(false, &error);
        assert_eq!(code, EXIT_NO_DEVICE);
        assert!(stdout.is_none());
        assert!(stderr.unwrap().contains("NotFound"));

        let (code, stdout, stderr) = format_failure(true, &anyhow::anyhow!("no flipper found"));
        assert_eq!(code, EXIT_NO_DEVICE);
        assert!(stderr.is_none());
        let parsed: Value = serde_json::from_str(&stdout.unwrap()).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["kind"], "not-found");

        let (code, stdout, stderr) = format_failure(false, &anyhow::anyhow!("boom"));
        assert_eq!(code, EXIT_FAILED);
        assert!(stdout.is_none());
        assert_eq!(stderr.unwrap(), "error: boom");
    }
}
