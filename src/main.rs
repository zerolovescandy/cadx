use std::process::ExitCode;

use clap::Parser;

use cadx::cli::{execute, Cli};
use cadx::output::serialize_json;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let pretty = cli.pretty;
    match execute(cli) {
        Ok(Some(json_out)) => {
            println!("{json_out}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            let envelope = err.to_envelope();
            let out = serialize_json(&envelope, pretty).unwrap_or_else(|_| {
                format!(
                    r#"{{"ok":false,"error":{{"code":"{}","message":"{}"}}}}"#,
                    err.code(),
                    err
                )
            });
            println!("{out}");
            ExitCode::FAILURE
        }
    }
}
