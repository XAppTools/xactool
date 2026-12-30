use xactool::Report;
fn main() -> std::process::ExitCode {
    let mut report = Report::default();
    let mut format = String::new();
    match xactool::execute(std::env::args_os().skip(1), None) {
        Ok((result, output)) => {
            report = result;
            format = output;
        }
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => error.exit(),
        Err(error) => {
            let mut raw = std::env::args_os().skip(1);
            while let Some(arg) = raw.next() {
                if arg == "--" {
                    break;
                }
                if arg == "--output-format" {
                    if let Some(value) = raw.next() {
                        format = value.to_string_lossy().into_owned();
                    }
                    break;
                }
                if let Some(value) = arg
                    .to_str()
                    .and_then(|s| s.strip_prefix("--output-format="))
                {
                    format = value.to_owned();
                    break;
                }
            }
            let message = error.to_string();
            report
                .errors
                .push(message.trim_start_matches("error: ").trim().into());
        }
    }
    for message in &report.errors {
        eprintln!("xactool: {message}");
    }
    if let Err(error) = report.write(&format, std::io::stdout().lock()) {
        eprintln!("Cannot write diagnostics: {error}");
        return std::process::ExitCode::FAILURE;
    }
    if report.errors.is_empty() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
