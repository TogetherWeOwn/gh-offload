use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    match gh_offload::run(std::env::args_os().skip(1), &mut io::stdout().lock()) {
        Ok(code) => ExitCode::from(code),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::from(4),
        Err(_) => {
            eprintln!("Could not write the preview result.");
            ExitCode::from(4)
        }
    }
}
